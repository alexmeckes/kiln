//! Incremental device transfers. Partial resources are private to this renderer;
//! dropping the pending import cancels it without replacing a live cache entry.
use super::*;
use std::collections::VecDeque;

/// One bounded transfer/allocation/publication step. `metadata` is present only
/// after the complete asset has been atomically published.
pub struct UploadProgress {
    pub bytes: usize,
    pub metadata: Option<String>,
}
struct ImageWork {
    key: usize,
    srgb: bool,
    aliased: bool,
    mip_count: u32,
    needs_gpu_mips: bool,
    image: texture::Image,
    texture: Option<wgpu::Texture>,
    level: usize,
    row: u32,
}
struct CompressedImageWork {
    key: usize,
    aliased: bool,
    ktx2: engine_assets::moldpack::Ktx2Texture,
    texture: Option<wgpu::Texture>,
    level: usize,
}
struct MeshWork {
    source: Option<glb::ImportedPrimitive>,
    staging_static_vertices: Vec<StaticVertex>,
    mesh: Option<Mesh>,
    bounds: (Vec3, Vec3),
    max_dimension: u32,
    mega_eligible: bool,
    storage_vertices: bool,
    retain_cpu_vertices: bool,
    compact_vertices: bool,
    offset: usize,
    indices: bool,
}
enum Work {
    Image(ImageWork),
    CompressedImage(CompressedImageWork),
    Mesh(Box<MeshWork>),
}
enum Output {
    Mesh {
        asset: Asset,
        descriptors: BTreeMap<usize, glb::ImportedTexture>,
    },
    Texture {
        size: [u32; 2],
        environment: environment::ImageLighting,
        lazy_ldr_cpu_fallback: Option<LazyLdrEnvSource>,
        bytes: usize,
    },
}
pub(super) struct PendingUpload {
    id: String,
    metadata: String,
    work: VecDeque<Work>,
    views: BTreeMap<(usize, bool), wgpu::TextureView>,
    pending_mips: Vec<(wgpu::Texture, u32, bool)>,
    output: Output,
}
pub(super) struct MeshUploadMeta {
    pub(super) metadata: String,
    pub(super) bytes: usize,
    pub(super) resident_bytes: usize,
    pub(super) texture_bytes: usize,
    pub(super) aliased: bool,
    pub(super) bc_textures_supported: bool,
    pub(super) etc2_textures_supported: bool,
    pub(super) max_dimension: u32,
    pub(super) gpu_pre_skin_storage: bool,
}

impl PendingUpload {
    fn image_work(key: usize, image: texture::Image, srgb: bool, aliased: bool) -> Work {
        let mip_count = image.mip_count.max(image.levels.len() as u32);
        let needs_gpu_mips = image.needs_gpu_mipmaps();
        Work::Image(ImageWork {
            key,
            srgb,
            aliased,
            mip_count,
            needs_gpu_mips,
            image,
            texture: None,
            level: 0,
            row: 0,
        })
    }
    fn compressed_image_work(
        key: usize,
        ktx2: engine_assets::moldpack::Ktx2Texture,
        aliased: bool,
    ) -> Work {
        Work::CompressedImage(CompressedImageWork {
            key,
            aliased,
            ktx2,
            texture: None,
            level: 0,
        })
    }
    pub(super) fn texture(
        id: &str,
        metadata: String,
        prepared: PreparedTexture,
        aliased: bool,
        bc_textures_supported: bool,
        etc2_textures_supported: bool,
        retain_cpu_ldr_fallback: bool,
    ) -> Result<Self, String> {
        let (width, height) = prepared.texture.dimensions();
        let size = [width, height];
        let lazy_ldr_cpu_fallback =
            if retain_cpu_ldr_fallback && prepared.environment.equirectangular {
                match &prepared.texture {
                    texture::DecodedTexture::Compressed(ktx2) => Some(LazyLdrEnvSource::Ktx2 {
                        format: ktx2.format,
                        mip0: ktx2.levels[0].clone(),
                    }),
                    texture::DecodedTexture::Rgba(img) => {
                        let chosen = img
                            .levels
                            .iter()
                            .find(|m| m.width <= 256 && m.height <= 128)
                            .unwrap_or(&img.levels[0]);
                        Some(LazyLdrEnvSource::Rgba {
                            width: chosen.width,
                            height: chosen.height,
                            rgba: chosen.rgba.clone(),
                        })
                    }
                }
            } else {
                None
            };
        let (bytes, work) = match prepared.texture {
            texture::DecodedTexture::Compressed(ktx2)
                if ktx2
                    .format
                    .supported_by_gpu(bc_textures_supported, etc2_textures_supported)
                    && ktx2.is_block_aligned() =>
            {
                let bytes = ktx2.gpu_bytes();
                let view_aliased = aliased && ktx2.format.is_srgb();
                (
                    bytes,
                    VecDeque::from([Self::compressed_image_work(0, ktx2, view_aliased)]),
                )
            }
            other => {
                let image = match other {
                    texture::DecodedTexture::Rgba(img) => img,
                    texture::DecodedTexture::Compressed(ktx2) => {
                        texture::ktx2_to_rgba_image(&ktx2)?
                    }
                };
                if aliased {
                    (
                        image.bytes(),
                        VecDeque::from([Self::image_work(0, image, true, true)]),
                    )
                } else {
                    let linear = texture::linear_image(&image);
                    (
                        image.bytes() * 2,
                        VecDeque::from([
                            Self::image_work(0, image, true, false),
                            Self::image_work(0, linear, false, false),
                        ]),
                    )
                }
            }
        };
        Ok(Self {
            id: id.into(),
            metadata,
            work,
            views: BTreeMap::new(),
            pending_mips: Vec::new(),
            output: Output::Texture {
                size,
                environment: prepared.environment,
                lazy_ldr_cpu_fallback,
                bytes,
            },
        })
    }
    pub(super) fn mesh(
        id: &str,
        parsed: glb::ImportedAsset,
        bounds: Vec<(Vec3, Vec3)>,
        meta: MeshUploadMeta,
    ) -> Result<Self, String> {
        let MeshUploadMeta {
            metadata,
            bytes,
            resident_bytes,
            texture_bytes,
            aliased,
            bc_textures_supported,
            etc2_textures_supported,
            max_dimension,
            gpu_pre_skin_storage,
        } = meta;
        let mut work = VecDeque::with_capacity(
            (parsed.images.len() + parsed.compressed_images.len()) * if aliased { 1 } else { 2 }
                + parsed.primitives.len(),
        );
        let primitive_count = parsed.primitives.len();
        for (key, image) in parsed.images {
            if aliased {
                work.push_back(Self::image_work(key, image, true, true));
            } else {
                let linear = texture::linear_image(&image);
                work.push_back(Self::image_work(key, image, true, false));
                work.push_back(Self::image_work(key, linear, false, false));
            }
        }
        for (key, ktx2) in parsed.compressed_images {
            if ktx2
                .format
                .supported_by_gpu(bc_textures_supported, etc2_textures_supported)
                && ktx2.is_block_aligned()
            {
                let view_aliased = aliased && ktx2.format.is_srgb();
                work.push_back(Self::compressed_image_work(key, ktx2, view_aliased));
            } else {
                let image = texture::ktx2_to_rgba_image(&ktx2)?;
                if aliased {
                    work.push_back(Self::image_work(key, image, true, true));
                } else {
                    let linear = texture::linear_image(&image);
                    work.push_back(Self::image_work(key, image, true, false));
                    work.push_back(Self::image_work(key, linear, false, false));
                }
            }
        }
        let has_skins = !parsed.skins.is_empty();
        for (source, bounds) in parsed.primitives.into_iter().zip(bounds) {
            let retain_cpu_vertices = has_skins || !source.morph_targets.is_empty();
            let compact_vertices = !retain_cpu_vertices;
            let mega_eligible =
                compact_vertices && !source.vertices.is_empty() && !source.indices.is_empty();
            let storage_vertices = has_skins && gpu_pre_skin_storage && !source.vertices.is_empty();
            work.push_back(Work::Mesh(Box::new(MeshWork {
                source: Some(source),
                staging_static_vertices: Vec::new(),
                mesh: None,
                bounds,
                max_dimension,
                mega_eligible,
                storage_vertices,
                retain_cpu_vertices,
                compact_vertices,
                offset: 0,
                indices: false,
            })));
        }
        Ok(Self {
            id: id.into(),
            metadata,
            work,
            views: BTreeMap::new(),
            pending_mips: Vec::new(),
            output: Output::Mesh {
                descriptors: parsed.textures,
                asset: Asset {
                    nodes: parsed.nodes,
                    skins: parsed.skins,
                    parts: Vec::with_capacity(primitive_count),
                    min: parsed.min,
                    max: parsed.max,
                    bytes,
                    resident_bytes,
                    texture_bytes,
                    textures: BTreeMap::new(),
                    #[cfg(not(target_arch = "wasm32"))]
                    embedded_default_sampler: BTreeSet::new(),
                },
            },
        })
    }
    fn release_mega_allocations(
        &mut self,
        mega_buffer: &mut crate::mega_buffer::GeometryMegaBuffer,
    ) {
        for work in &mut self.work {
            if let Work::Mesh(mesh_work) = work
                && let Some(mesh) = mesh_work.mesh.as_mut()
                && let Some(alloc) = mesh.mega_alloc.take()
            {
                mega_buffer.free(alloc);
            }
        }
        if let Output::Mesh { asset, .. } = &mut self.output {
            for part in &mut asset.parts {
                if let Some(alloc) = part.mega_alloc.take() {
                    mega_buffer.free(alloc);
                }
            }
        }
    }
    fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mega_buffer: &mut crate::mega_buffer::GeometryMegaBuffer,
        budget: usize,
    ) -> usize {
        let (bytes, done) = match self.work.front_mut().unwrap() {
            Work::Image(work) => work.step(device, queue, budget),
            Work::CompressedImage(work) => work.step(device, queue, budget),
            Work::Mesh(work) => work.step(device, queue, mega_buffer, budget),
        };
        if done {
            match self.work.pop_front().unwrap() {
                Work::Image(work) => {
                    let tex = work.texture.unwrap();
                    if work.aliased {
                        self.views
                            .insert((work.key, true), tex.create_view(&Default::default()));
                        self.views.insert(
                            (work.key, false),
                            tex.create_view(&wgpu::TextureViewDescriptor {
                                format: Some(wgpu::TextureFormat::Rgba8Unorm),
                                ..Default::default()
                            }),
                        );
                    } else {
                        self.views
                            .insert((work.key, work.srgb), tex.create_view(&Default::default()));
                    }
                    if work.needs_gpu_mips {
                        self.pending_mips.push((tex, work.mip_count, work.srgb));
                    }
                }
                Work::CompressedImage(work) => {
                    let tex = work.texture.unwrap();
                    let primary = tex.create_view(&Default::default());
                    let linear = if work.aliased
                        && let Some(alias_fmt) =
                            texture_gpu::compressed_linear_alias_format(work.ktx2.format)
                    {
                        tex.create_view(&wgpu::TextureViewDescriptor {
                            format: Some(alias_fmt),
                            ..Default::default()
                        })
                    } else {
                        primary.clone()
                    };
                    self.views.insert((work.key, true), primary);
                    self.views.insert((work.key, false), linear);
                }
                Work::Mesh(work) => {
                    if let Output::Mesh { asset, .. } = &mut self.output {
                        asset.parts.push(work.mesh.unwrap());
                    }
                }
            }
        }
        bytes
    }
    fn flush_pending_mips(
        pending_mips: Vec<(wgpu::Texture, u32, bool)>,
        renderer: &mut SceneRenderer,
    ) {
        if pending_mips.is_empty() {
            return;
        }
        let mut encoder = renderer
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Batched staged GPU mipmap generation"),
            });
        for (tex, mip_count, srgb) in &pending_mips {
            renderer.gpu_mipmaps.generate(
                &renderer.device,
                &mut renderer.shader_cache,
                &mut encoder,
                tex,
                *mip_count,
                *srgb,
            );
        }
        renderer.queue.submit([encoder.finish()]);
        renderer.gpu_mipmaps.record_batched_submit();
    }
    fn publish(self, renderer: &mut SceneRenderer) -> Result<String, RenderError> {
        let pending_mips = self.pending_mips;
        match self.output {
            Output::Mesh {
                mut asset,
                descriptors,
            } => {
                // Recheck against live caches: another public operation may have
                // imported assets between steps. Never evict active data to fit.
                if let Err(err) =
                    renderer.check_texture_budget(asset.texture_bytes, descriptors.len(), None)
                {
                    renderer.free_asset_mega_allocations(&mut asset);
                    return Err(err);
                }
                let (mut resident, mut source, mut parts) = (0usize, 0usize, 0usize);
                for (id, existing) in renderer.assets.iter() {
                    resident += existing.resident_bytes;
                    if *id != self.id {
                        source += existing.bytes;
                    }
                    parts += existing.parts.len();
                }
                let mesh_budget = renderer.resource_limits.mesh_cache_bytes();
                let max_parts = renderer.resource_limits.max_mesh_parts as usize;
                if resident + asset.resident_bytes > mesh_budget
                    || source + asset.bytes > mesh_budget
                    || parts + asset.parts.len() > max_parts
                {
                    renderer.free_asset_mega_allocations(&mut asset);
                    return Err(error("Mesh cache changed during staged admission"));
                }
                Self::flush_pending_mips(pending_mips, renderer);
                #[cfg(not(target_arch = "wasm32"))]
                let mut embedded_default_sampler = BTreeSet::new();
                #[cfg(not(target_arch = "wasm32"))]
                let mut linear_embedded_indices = BTreeSet::new();
                #[cfg(not(target_arch = "wasm32"))]
                for part in &asset.parts {
                    if let Some(idx) = part.normal_texture {
                        linear_embedded_indices.insert(idx);
                    }
                    if let Some(idx) = part.metallic_roughness_texture {
                        linear_embedded_indices.insert(idx);
                    }
                    if let Some(idx) = part.occlusion_texture {
                        linear_embedded_indices.insert(idx);
                    }
                }
                asset.textures = descriptors
                    .into_iter()
                    .map(|(id, descriptor)| {
                        #[cfg(not(target_arch = "wasm32"))]
                        if descriptor.sampler == texture::Sampler::default() {
                            embedded_default_sampler.insert(id);
                        }
                        (
                            id,
                            GpuTexture {
                                srgb: self.views[&(descriptor.image, true)].clone(),
                                linear: self.views[&(descriptor.image, false)].clone(),
                                sampler: texture_gpu::create_sampler(
                                    &renderer.device,
                                    descriptor.sampler,
                                    renderer.anisotropy_clamp,
                                ),
                            },
                        )
                    })
                    .collect();
                #[cfg(not(target_arch = "wasm32"))]
                {
                    asset.embedded_default_sampler = embedded_default_sampler;
                }
                if !renderer.instance_sets.is_empty() {
                    renderer.instance_sets.retain(|_, c| c.mesh != self.id);
                    renderer.instance_set_generation =
                        renderer.instance_set_generation.wrapping_add(1);
                }
                let existing_mesh_id = renderer.assets.get_id(&self.id);
                let (mesh_id, replaced) = renderer.assets.insert_replace(self.id, asset);
                #[cfg(target_arch = "wasm32")]
                let _ = mesh_id;
                if let Some(mut old_asset) = replaced {
                    renderer.free_asset_mega_allocations(&mut old_asset);
                }
                #[cfg(not(target_arch = "wasm32"))]
                {
                    if let Some(old_mesh_id) = existing_mesh_id {
                        renderer.bindless_textures.unregister_mesh(old_mesh_id.0);
                    }
                    if renderer.bindless_textures.is_supported() {
                        let published = renderer.assets.by_id(mesh_id);
                        for (&tex_idx, gpu_tex) in &published.textures {
                            if published.embedded_default_sampler.contains(&tex_idx) {
                                let is_linear = linear_embedded_indices.contains(&tex_idx);
                                let view = if is_linear {
                                    gpu_tex.linear.clone()
                                } else {
                                    gpu_tex.srgb.clone()
                                };
                                let _ = renderer.bindless_textures.register_with_flags(
                                    crate::bindless_textures::BindlessTextureKey::Embedded(
                                        mesh_id.0,
                                        tex_idx as u32,
                                    ),
                                    view,
                                    is_linear,
                                    false,
                                );
                            }
                        }
                    }
                }
                if let Some(mesh_id) = existing_mesh_id {
                    renderer.invalidate_materials_for_mesh(mesh_id);
                } else {
                    renderer.note_material_cache_retained();
                }
                renderer.geometry_generation = renderer.geometry_generation.wrapping_add(1);
                renderer.opaque_bundles.invalidate();
                renderer.shadow_cache.invalidate_all();
                if let Some(culler) = &mut renderer.gpu_cull {
                    culler.invalidate_cached_dispatch();
                }
            }
            Output::Texture {
                size,
                environment,
                lazy_ldr_cpu_fallback,
                bytes,
            } => {
                renderer.check_texture_budget(bytes, 3, Some(&self.id))?;
                Self::flush_pending_mips(pending_mips, renderer);
                let mut views = self.views;
                let srgb_view = views.remove(&(0, true)).expect("staged sRGB texture view");
                let linear_view = views
                    .remove(&(0, false))
                    .expect("staged linear texture view");
                let sprite_nearest = texture_gpu::bind(
                    &renderer.device,
                    &renderer.texture_layout,
                    &srgb_view,
                    texture::Sampler::sprite(false),
                );
                let sprite_linear = texture_gpu::bind(
                    &renderer.device,
                    &renderer.texture_layout,
                    &srgb_view,
                    texture::Sampler::sprite(true),
                );
                let asset = TextureAsset {
                    size,
                    environment,
                    bytes,
                    maps: GpuTexture {
                        srgb: srgb_view,
                        linear: linear_view,
                        sampler: texture_gpu::create_sampler(
                            &renderer.device,
                            texture::Sampler::default(),
                            renderer.anisotropy_clamp,
                        ),
                    },
                    prefiltered_env: None,
                    lazy_ldr_cpu_fallback,
                    #[cfg(not(target_arch = "wasm32"))]
                    default_sampler: true,
                    sprite_nearest,
                    sprite_linear,
                    last_used_frame: std::cell::Cell::new(renderer.texture_lru_clock),
                };
                let existing_tex_id = renderer.textures.get_id(&self.id);
                let bindless_view = asset.maps.srgb.clone();
                let tex_handle = renderer.textures.insert(self.id, asset);
                if existing_tex_id.is_some() {
                    let _ = renderer.bindless_textures.unregister_key(
                        crate::bindless_textures::BindlessTextureKey::EnvPrefiltered(tex_handle.0),
                    );
                    if renderer
                        .bindless_textures
                        .update_with_flags(
                            crate::bindless_textures::BindlessTextureKey::External(tex_handle.0),
                            bindless_view.clone(),
                            false,
                            false,
                        )
                        .is_none()
                    {
                        renderer
                            .bindless_textures
                            .register(tex_handle.0, bindless_view);
                    }
                } else {
                    renderer
                        .bindless_textures
                        .register(tex_handle.0, bindless_view);
                }
                renderer.textures_generation = renderer.textures_generation.wrapping_add(1);
                renderer.material_alpha_test_generation =
                    renderer.material_alpha_test_generation.wrapping_add(1);
                if let Some(old_handle) = existing_tex_id {
                    renderer.invalidate_materials_for_texture(old_handle);
                } else {
                    renderer.note_material_cache_retained();
                }
                renderer.shadow_cache.invalidate_all();
            }
        }
        Ok(self.metadata)
    }
}
impl ImageWork {
    fn step(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, budget: usize) -> (usize, bool) {
        let first = &self.image.levels[0];
        if self.texture.is_none() {
            const ALIASED_VIEW_FORMATS: &[wgpu::TextureFormat] = &[wgpu::TextureFormat::Rgba8Unorm];
            self.texture = Some(device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Staged material image"),
                size: wgpu::Extent3d {
                    width: first.width,
                    height: first.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: self.mip_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: if self.srgb {
                    wgpu::TextureFormat::Rgba8UnormSrgb
                } else {
                    wgpu::TextureFormat::Rgba8Unorm
                },
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | if self.needs_gpu_mips {
                        wgpu::TextureUsages::RENDER_ATTACHMENT
                    } else {
                        wgpu::TextureUsages::empty()
                    },
                view_formats: if self.aliased {
                    ALIASED_VIEW_FORMATS
                } else {
                    &[]
                },
            }));
            return (0, false);
        }
        // Coalesce consecutive small tail mip levels within a single byte budget
        // so streaming a full mip chain does not stall for 6+ frames on <64 KiB tail mips.
        let mut total_bytes = 0usize;
        let mut remaining_budget = budget;
        while self.level < self.image.levels.len() {
            let mip = &self.image.levels[self.level];
            let (rows, bytes) = texture_rows(mip.width, mip.height - self.row, remaining_budget);
            if rows == 0 {
                break;
            }
            let offset = self.row as usize * mip.width as usize * 4;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: self.texture.as_ref().unwrap(),
                    mip_level: self.level as u32,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: self.row,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &mip.rgba[offset..offset + bytes],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(mip.width * 4),
                    rows_per_image: Some(rows),
                },
                wgpu::Extent3d {
                    width: mip.width,
                    height: rows,
                    depth_or_array_layers: 1,
                },
            );
            total_bytes += bytes;
            remaining_budget -= bytes;
            self.row += rows;
            if self.row == mip.height {
                // Release CPU mip bytes immediately once every row of this level is queued.
                self.image.levels[self.level].rgba = Vec::new();
                self.level += 1;
                self.row = 0;
            } else {
                break;
            }
        }
        let done = self.level == self.image.levels.len();
        if done {
            self.image.levels = Vec::new();
        }
        (total_bytes, done)
    }
}
impl CompressedImageWork {
    fn step(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, budget: usize) -> (usize, bool) {
        if self.texture.is_none() {
            let format = texture_gpu::wgpu_compressed_format(self.ktx2.format);
            let view_formats = texture_gpu::compressed_view_formats(self.ktx2.format, self.aliased);
            self.texture = Some(device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Staged compressed KTX2 BCn/ETC2 image"),
                size: wgpu::Extent3d {
                    width: self.ktx2.width,
                    height: self.ktx2.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: self.ktx2.levels.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats,
            }));
            return (0, false);
        }
        let mut total_bytes = 0usize;
        while self.level < self.ktx2.levels.len() {
            let mip = &self.ktx2.levels[self.level];
            let mip_bytes = mip.data.len();
            if total_bytes > 0 && total_bytes + mip_bytes > budget {
                break;
            }
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: self.texture.as_ref().unwrap(),
                    mip_level: self.level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &mip.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(mip.bytes_per_row),
                    rows_per_image: Some(mip.blocks_y),
                },
                wgpu::Extent3d {
                    width: mip.blocks_x * 4,
                    height: mip.blocks_y * 4,
                    depth_or_array_layers: 1,
                },
            );
            total_bytes += mip_bytes;
            self.ktx2.levels[self.level].data = Vec::new();
            self.level += 1;
        }
        let done = self.level == self.ktx2.levels.len();
        if done {
            self.ktx2.levels = Vec::new();
        }
        (total_bytes, done)
    }
}
impl MeshWork {
    fn step(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mega_buffer: &mut crate::mega_buffer::GeometryMegaBuffer,
        budget: usize,
    ) -> (usize, bool) {
        if let Some(p) = self.source.take() {
            debug_assert_eq!(p.double_sided, p.features.double_sided);
            let gpu_morph = if !p.morph_targets.is_empty() && !p.vertices.is_empty() {
                crate::morph_gpu::GpuMorphTable::from_targets(
                    device,
                    queue,
                    p.vertices.len(),
                    &p.morph_targets,
                    self.max_dimension,
                )
                .ok()
            } else {
                None
            };
            let mega_alloc = if self.mega_eligible && mega_buffer.is_enabled() {
                u32::try_from(p.vertices.len())
                    .ok()
                    .zip(u32::try_from(p.indices.len()).ok())
                    .and_then(|(v_count, i_count)| mega_buffer.allocate(device, v_count, i_count))
            } else {
                None
            };
            let (vertices, indices) = if mega_alloc.is_some() {
                (None, None)
            } else {
                let buffer = |label, size, usage| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some(label),
                        size,
                        usage: usage | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                };
                let vertex_usage = if self.storage_vertices {
                    wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE
                } else {
                    wgpu::BufferUsages::VERTEX
                };
                let gpu_vertex_stride = if self.compact_vertices {
                    std::mem::size_of::<StaticVertex>()
                } else {
                    std::mem::size_of::<Vertex>()
                };
                (
                    Some(buffer(
                        "Staged vertices",
                        (p.vertices.len() * gpu_vertex_stride) as u64,
                        vertex_usage,
                    )),
                    Some(buffer(
                        "Staged indices",
                        (p.indices.len() * 4) as u64,
                        wgpu::BufferUsages::INDEX,
                    )),
                )
            };
            let (cpu_positions, cpu_vertices) = if self.retain_cpu_vertices {
                (Vec::new(), p.vertices)
            } else {
                let positions: Vec<[f32; 3]> = p.vertices.iter().map(|v| v.position).collect();
                self.staging_static_vertices =
                    p.vertices.iter().map(StaticVertex::from_vertex).collect();
                (positions, Vec::new())
            };
            self.mesh = Some(Mesh {
                vertices,
                indices,
                mega_alloc,
                compact_vertices: self.compact_vertices,
                count: p.indices.len() as u32,
                cpu_positions,
                cpu_vertices,
                triangles: p.indices,
                local_bounds: self.bounds,
                morph_targets: p.morph_targets,
                morph_weights: p.morph_weights,
                gpu_morph,
                node: Some(p.node),
                source_world: p.source_world,
                color: p.color,
                roughness: p.roughness,
                metallic: p.metallic,
                color_texture: p.color_texture,
                normal_texture: p.normal_texture,
                metallic_roughness_texture: p.metallic_roughness_texture,
                emissive_texture: p.emissive_texture,
                occlusion_texture: p.occlusion_texture,
                features: p.features,
                material_name: p.material_name,
                has_uv: p.has_uv,
                has_uv1: p.has_uv1,
            });
            return (0, false);
        }
        let mesh = self.mesh.as_ref().unwrap();
        let data: &[u8] = if self.indices {
            bytemuck::cast_slice(&mesh.triangles)
        } else if self.retain_cpu_vertices {
            bytemuck::cast_slice(&mesh.cpu_vertices)
        } else {
            bytemuck::cast_slice(&self.staging_static_vertices)
        };
        let bytes = buffer_bytes(data.len() - self.offset, budget);
        if bytes > 0 {
            let chunk = &data[self.offset..self.offset + bytes];
            if let Some(alloc) = mesh.mega_alloc {
                if self.indices {
                    mega_buffer.write_index_bytes(queue, alloc, self.offset, chunk);
                } else {
                    mega_buffer.write_vertex_bytes(queue, alloc, self.offset, chunk);
                }
            } else {
                let buffer = if self.indices {
                    mesh.indices
                        .as_ref()
                        .expect("per-mesh index buffer allocated")
                } else {
                    mesh.vertices
                        .as_ref()
                        .expect("per-mesh vertex buffer allocated")
                };
                queue.write_buffer(buffer, self.offset as u64, chunk);
            }
        }
        self.offset += bytes;
        if self.offset == data.len() {
            if self.indices {
                return (bytes, true);
            }
            // Drop temporary CPU vertex staging immediately once uploaded to GPU.
            self.staging_static_vertices = Vec::new();
            self.indices = true;
            self.offset = 0;
        }
        (bytes, false)
    }
}
fn texture_rows(width: u32, remaining: u32, budget: usize) -> (u32, usize) {
    let stride = width as usize * 4;
    let rows = remaining.min((budget / stride) as u32);
    (rows, rows as usize * stride)
}
fn buffer_bytes(remaining: usize, budget: usize) -> usize {
    remaining.min(budget / 4 * 4)
}
impl SceneRenderer {
    pub(super) fn require_upload_idle(&self) -> Result<(), RenderError> {
        if self.pending_upload.is_some() {
            Err(error("A render upload is already pending"))
        } else {
            Ok(())
        }
    }
    /// Discard partial device resources; the prior live asset remains unchanged.
    pub fn cancel_upload(&mut self) {
        if let Some(mut pending) = self.pending_upload.take() {
            pending.release_mega_allocations(&mut self.mega_buffer);
        }
    }
    /// At most one allocation, byte transfer, or final publication. The budget
    /// must fit a maximum-width image row (16 KiB), and never exceeds 2 MiB.
    /// Driver allocation and final binding creation are not time-preemptible.
    pub fn advance_upload(&mut self, byte_budget: usize) -> Result<UploadProgress, RenderError> {
        if !(16 * 1024..=2 * 1024 * 1024).contains(&byte_budget) {
            return Err(error("Upload step budget must be 16 KiB through 2 MiB"));
        }
        let mut pending = self
            .pending_upload
            .take()
            .ok_or_else(|| error("No render upload pending"))?;
        if pending.work.is_empty() {
            return pending.publish(self).map(|metadata| UploadProgress {
                bytes: 0,
                metadata: Some(metadata),
            });
        }
        let bytes = pending.step(
            &self.device,
            &self.queue,
            &mut self.mega_buffer,
            byte_budget,
        );
        self.pending_upload = Some(pending);
        Ok(UploadProgress {
            bytes,
            metadata: None,
        })
    }
    pub(super) fn finish_upload_synchronously(&mut self) -> Result<String, RenderError> {
        loop {
            if let Some(metadata) = self.advance_upload(2 * 1024 * 1024)?.metadata {
                return Ok(metadata);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn texture_chunks_cover_odd_rows_and_all_mips_within_budget() {
        for width in [1, 3, 255, 1025, 4096] {
            for budget in [16384, 65537, 262144] {
                let mut remaining = 4096;
                let mut total = 0;
                while remaining > 0 {
                    let (rows, bytes) = texture_rows(width, remaining, budget);
                    assert!(rows > 0 && bytes <= budget);
                    remaining -= rows;
                    total += bytes;
                }
                assert_eq!(total, width as usize * 4096 * 4);
            }
        }
    }
    #[test]
    fn buffer_chunks_preserve_alignment_and_tail() {
        for size in [0, 4, 262140, 262144, 262148, 1_048_580] {
            let mut remaining = size;
            while remaining > 0 {
                let bytes = buffer_bytes(remaining, 262147);
                assert!(bytes > 0 && bytes <= 262147 && bytes.is_multiple_of(4));
                remaining -= bytes;
            }
        }
    }
    #[test]
    fn wave46_tail_mip_coalescing_respects_budget_and_reduces_step_count() {
        // Simulate a 256x256 mip chain (9 levels: 256 -> 128 -> ... -> 1) under a 64 KiB budget.
        let mut levels = Vec::new();
        let mut side = 256u32;
        loop {
            levels.push((side, side));
            if side == 1 {
                break;
            }
            side = (side / 2).max(1);
        }
        let budget = 64 * 1024usize;
        let expected_total: usize = levels
            .iter()
            .map(|&(w, h)| w as usize * h as usize * 4)
            .sum();
        let mut level = 0usize;
        let mut row = 0u32;
        let mut steps = 0usize;
        let mut uploaded = 0usize;
        while level < levels.len() {
            let mut step_bytes = 0usize;
            let mut rem = budget;
            while level < levels.len() {
                let (w, h) = levels[level];
                let (rows, bytes) = texture_rows(w, h - row, rem);
                if rows == 0 {
                    break;
                }
                step_bytes += bytes;
                rem -= bytes;
                row += rows;
                if row == h {
                    level += 1;
                    row = 0;
                } else {
                    break;
                }
            }
            assert!(step_bytes > 0 && step_bytes <= budget);
            uploaded += step_bytes;
            steps += 1;
        }
        assert_eq!(uploaded, expected_total);
        // 256x256 (256 KiB) takes 4 steps + 128x128 (64 KiB) takes 1 step + all 7 tail mips
        // (64x64..1x1 = ~21.8 KiB) coalesce into 1 step => 6 steps total instead of 12!
        assert_eq!(steps, 6);
    }
}
