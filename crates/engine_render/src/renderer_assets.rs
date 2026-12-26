//! Asset/resource import, staged GPU upload, retention, terrain, and authored material resolution.
use super::*;

impl SceneRenderer {
    pub fn set_environment(&mut self, json: &str) -> Result<(), RenderError> {
        let value: serde_json::Value = serde_json::from_str(json).map_err(error)?;
        let direction = if value.get("light_direction").is_some() {
            camera::vector(&value["light_direction"]).map_err(error)?
        } else {
            self.light_direction
        };
        let light = if value.get("light_color").is_some() {
            camera::vector(&value["light_color"]).map_err(error)?
        } else {
            self.light_color
        };
        let ambient = if value.get("ambient").is_some() {
            camera::vector(&value["ambient"]).map_err(error)?
        } else {
            self.ambient
        };
        let fog = if value.get("fog_color").is_some() {
            camera::vector(&value["fog_color"]).map_err(error)?
        } else {
            self.fog_color
        };
        let exposure = value
            .get("exposure")
            .map(|v| v.as_f64().unwrap_or(f64::NAN) as f32)
            .unwrap_or(self.exposure);
        let density = value
            .get("fog_density")
            .map(|v| v.as_f64().unwrap_or(f64::NAN) as f32)
            .unwrap_or(self.fog_density);
        if direction.length() < 0.001
            || light.min_element() < 0.
            || ambient.min_element() < 0.
            || fog.min_element() < 0.
            || !(0.01..=20.).contains(&exposure)
            || !(0.0..=1.0).contains(&density)
        {
            return Err(error("Invalid lighting, exposure, or fog values"));
        }
        let shadows = value
            .get("shadows")
            .map(|v| v.as_bool().ok_or_else(|| error("shadows must be boolean")))
            .transpose()?
            .unwrap_or(self.shadows);
        if self.shadows != shadows {
            self.shadow_cache.invalidate_all();
        }
        self.light_direction = direction.normalize();
        self.light_color = light;
        self.ambient = ambient;
        self.fog_color = fog;
        self.exposure = exposure;
        self.fog_density = density;
        self.shadows = shadows;
        Ok(())
    }
    pub fn import_glb(&mut self, asset_id: &str, bytes: &[u8]) -> Result<String, RenderError> {
        self.import_prepared_mesh(asset_id, PreparedMesh::decode(bytes).map_err(error)?)
    }
    pub fn import_prepared_mesh(
        &mut self,
        asset_id: &str,
        prepared: PreparedMesh,
    ) -> Result<String, RenderError> {
        self.begin_mesh_upload(asset_id, prepared)?;
        self.finish_upload_synchronously()
    }
    /// Begin an isolated import. Nothing is visible until advance_upload completes.
    pub fn begin_mesh_upload(
        &mut self,
        asset_id: &str,
        prepared: PreparedMesh,
    ) -> Result<(), RenderError> {
        self.require_upload_idle()?;
        if asset_id.len() != 64
            || !asset_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(error(
                "Asset ID must be a 64-character lowercase SHA-256 identifier",
            ));
        }
        let total: usize = self
            .assets
            .iter()
            .filter(|(id, _)| id.as_str() != asset_id)
            .map(|(_, a)| a.bytes)
            .sum();
        let mesh_budget = self.resource_limits.mesh_cache_bytes();
        if total + prepared.source_bytes > mesh_budget {
            return Err(error(format!(
                "Renderer asset cache ({:.1} MiB) exceeds {} MiB limit of source GLB data; raise [limits] mesh_cache_mb or preset = \"desktop\" / \"high\" in engine.toml, or remove unused meshes",
                (total + prepared.source_bytes) as f64 / (1024.0 * 1024.0),
                self.resource_limits.mesh_cache_mb
            )));
        }
        let PreparedMesh {
            source_bytes,
            parsed,
            bounds,
        } = prepared;
        let vram_copies = if self.view_formats_supported { 1 } else { 2 };
        let rgba_texture_bytes: usize = parsed
            .images
            .values()
            .map(|image| image.bytes() * vram_copies)
            .sum();
        let compressed_texture_bytes: usize = parsed
            .compressed_images
            .values()
            .map(|ktx| {
                if ktx
                    .format
                    .supported_by_gpu(self.bc_textures_supported, self.etc2_textures_supported)
                    && ktx.is_block_aligned()
                {
                    ktx.gpu_bytes()
                } else {
                    ktx.levels
                        .iter()
                        .map(|m| m.width as usize * m.height as usize * 4)
                        .sum::<usize>()
                        * vram_copies
                }
            })
            .sum();
        let texture_bytes = rgba_texture_bytes + compressed_texture_bytes;
        self.check_texture_budget(texture_bytes, parsed.textures.len(), None)?;
        if parsed.images.values().any(|image| {
            image.levels[0].width > self.max_dimension
                || image.levels[0].height > self.max_dimension
        }) || parsed
            .compressed_images
            .values()
            .any(|ktx| ktx.width > self.max_dimension || ktx.height > self.max_dimension)
        {
            return Err(error(
                "Mesh texture exceeds this adapter's maximum dimension",
            ));
        }
        let vertices: usize = parsed.primitives.iter().map(|p| p.vertices.len()).sum();
        let indices: usize = parsed.primitives.iter().map(|p| p.indices.len()).sum();
        let current_parts: usize = self.assets.values().map(|a| a.parts.len()).sum();
        let max_parts = self.resource_limits.max_mesh_parts as usize;
        if current_parts.saturating_add(parsed.primitives.len()) > max_parts {
            return Err(error(format!(
                "Mesh cache including staged import ({}) exceeds {max_parts} primitive parts; raise [limits] max_mesh_parts in engine.toml",
                current_parts.saturating_add(parsed.primitives.len())
            )));
        }
        // Account for GPU vertex/index data plus retained CPU picking geometry. Source size alone
        // is insufficient: many scene nodes can instance a compact accessor into expanded geometry.
        let metadata_bytes = parsed.nodes.capacity()
            * std::mem::size_of::<engine_assets::AssetNode>()
            + parsed.skins.capacity() * std::mem::size_of::<engine_assets::AssetSkin>()
            + parsed
                .nodes
                .iter()
                .map(|node| {
                    node.name.capacity() + node.children.capacity() * std::mem::size_of::<usize>()
                })
                .sum::<usize>()
            + parsed
                .skins
                .iter()
                .map(|skin| {
                    skin.name.capacity()
                        + skin.joints.capacity() * std::mem::size_of::<usize>()
                        + skin.inverse_bind_matrices.capacity()
                            * std::mem::size_of::<[[f32; 4]; 4]>()
                })
                .sum::<usize>();
        let morph_bytes: usize = parsed
            .primitives
            .iter()
            .map(|part| {
                let gpu_delta_bytes = crate::morph_gpu::GpuMorphTable::estimate_gpu_bytes(
                    part.vertices.len(),
                    &part.morph_targets,
                    self.max_dimension,
                );
                gpu_delta_bytes
                    + part.morph_weights.capacity() * std::mem::size_of::<f32>()
                    + part.morph_targets.capacity()
                        * std::mem::size_of::<engine_assets::MorphTarget>()
                    + part
                        .morph_targets
                        .iter()
                        .map(|target| {
                            (target.positions.capacity()
                                + target.normals.capacity()
                                + target.tangents.capacity())
                                * std::mem::size_of::<[f32; 3]>()
                        })
                        .sum::<usize>()
            })
            .sum();
        let has_skins = !parsed.skins.is_empty();
        let (gpu_vertex_bytes, cpu_vertex_bytes) =
            parsed
                .primitives
                .iter()
                .fold((0usize, 0usize), |(gpu_acc, cpu_acc), part| {
                    let deformed = has_skins || !part.morph_targets.is_empty();
                    let gpu_stride = if deformed {
                        std::mem::size_of::<Vertex>()
                    } else {
                        std::mem::size_of::<StaticVertex>()
                    };
                    let cpu_stride = if deformed {
                        std::mem::size_of::<Vertex>()
                    } else {
                        std::mem::size_of::<[f32; 3]>()
                    };
                    (
                        gpu_acc + part.vertices.len() * gpu_stride,
                        cpu_acc + part.vertices.len() * cpu_stride,
                    )
                });
        let resident_bytes =
            gpu_vertex_bytes + cpu_vertex_bytes + indices * 8 + metadata_bytes + morph_bytes;
        let prior_resident: usize = self.assets.values().map(|a| a.resident_bytes).sum();
        if resident_bytes + prior_resident > mesh_budget {
            return Err(error(format!(
                "Renderer mesh cache ({:.1} MiB) exceeds {} MiB of resident CPU/GPU geometry; raise [limits] mesh_cache_mb or preset = \"desktop\" / \"high\" in engine.toml",
                (resident_bytes + prior_resident) as f64 / (1024.0 * 1024.0),
                self.resource_limits.mesh_cache_mb
            )));
        }
        let metadata = serde_json::json!({
            "asset_id":asset_id, "node_selection":!parsed.nodes.is_empty(),
            "skins":parsed.skins.len(), "animated":parsed.animated, "character":!parsed.skins.is_empty(),
            "bounds_min":parsed.min.to_array(), "bounds_max":parsed.max.to_array(),
            "primitives":parsed.primitives.len(), "vertices":vertices, "triangles":indices/3,
            "textures":parsed.textures.len(), "images":parsed.images.len() + parsed.compressed_images.len(),
            "compressed_images":parsed.compressed_images.len(),
            "texture_gpu_bytes":texture_bytes, "warnings":parsed.warnings
        }).to_string();
        self.pending_upload = Some(
            upload::PendingUpload::mesh(
                asset_id,
                parsed,
                bounds,
                upload::MeshUploadMeta {
                    metadata,
                    bytes: source_bytes,
                    resident_bytes,
                    texture_bytes,
                    aliased: self.view_formats_supported,
                    bc_textures_supported: self.bc_textures_supported,
                    etc2_textures_supported: self.etc2_textures_supported,
                    max_dimension: self.max_dimension,
                    gpu_pre_skin_storage: self.gpu_pre_skinning.is_supported(),
                },
            )
            .map_err(error)?,
        );
        Ok(())
    }
    /// Device-cache observation only. No simulation, decoding or allocation.
    pub fn has_render_asset(&self, kind: &str, id: &str) -> Result<bool, RenderError> {
        match kind {
            "mesh" => Ok(self.assets.contains_key(id)),
            "texture" => Ok(self.textures.contains_key(id)),
            "material_program" => Ok(self.programs.borrow().programs.contains_key(id)),
            "instance_table" => Ok(self.instance_tables.contains_key(id)),
            "vat_atlas" => Ok(self.vat_atlases.contains_key(id)),
            _ => Err(error("Unknown render asset kind")),
        }
    }
    /// Decode and upload a compact binary `.vat` (`KVAT1`) Vertex Animation Texture atlas into
    /// GPU memory for instanced `engine.vat_crowd@1` rendering.
    pub fn load_vat_atlas(&mut self, id: &str, bytes: &[u8]) -> Result<(), String> {
        if !engine_model::is_lowercase_sha256(id) {
            return Err("VAT atlas ID must be a 64-character lowercase SHA-256 identifier".into());
        }
        let asset = crate::vat::decode_vat_atlas_v1(bytes)?;
        if asset.atlas.width > self.max_dimension || asset.atlas.height > self.max_dimension {
            return Err(format!(
                "VAT atlas dimensions ({}x{}) exceed adapter max_dimension ({})",
                asset.atlas.width, asset.atlas.height, self.max_dimension
            ));
        }
        let new_bytes = asset.atlas.gpu_bytes()
            + asset.vertices.len() * std::mem::size_of::<crate::vat::VatGpuVertex>()
            + asset.indices.len() * std::mem::size_of::<u32>();
        let prior_bytes: usize = self
            .vat_atlases
            .iter()
            .filter(|(k, _)| k.as_str() != id)
            .map(|(_, a)| {
                a.gpu_atlas.gpu_bytes()
                    + a.gpu_mesh.vertex_count() as usize
                        * std::mem::size_of::<crate::vat::VatGpuVertex>()
                    + a.gpu_mesh.index_count() as usize * std::mem::size_of::<u32>()
            })
            .sum();
        if prior_bytes.saturating_add(new_bytes) > crate::vat::MAX_VAT_ASSET_BYTES
            || (self.vat_atlases.len() >= 256 && !self.vat_atlases.contains_key(id))
        {
            return Err("Renderer VAT atlas cache exceeds 256 atlases or 64 MiB GPU budget".into());
        }
        let pipeline = self.vat_pipeline.get_or_insert_with(|| {
            crate::vat::VatCrowdPipeline::new_configured_with_cache(
                &self.device,
                self.active_accumulation.format(),
                Some(wgpu::TextureFormat::Depth24Plus),
                Some(wgpu::TextureFormat::Depth32Float),
                1,
                self.pipeline_cache.as_ref(),
            )
        });
        let shadow_cameras = self.vat_shadow_cameras.get_or_insert_with(|| {
            [
                pipeline.create_camera_buffer(&self.device, "VAT crowd shadow cascade 0 camera"),
                pipeline.create_camera_buffer(&self.device, "VAT crowd shadow cascade 1 camera"),
            ]
        });
        let gpu_atlas = asset.atlas.upload(&self.device, &self.queue);
        let gpu_mesh = pipeline.upload_mesh(&self.device, &asset.vertices, &asset.indices);
        let color_bind_group = pipeline.create_atlas_bind_group(&self.device, &gpu_atlas);
        let shadow_bind_groups = [
            pipeline.create_atlas_bind_group_with_camera(
                &self.device,
                &shadow_cameras[0],
                &gpu_atlas,
            ),
            pipeline.create_atlas_bind_group_with_camera(
                &self.device,
                &shadow_cameras[1],
                &gpu_atlas,
            ),
        ];
        let local_bounds = asset.atlas.local_bounds();
        let replaced = self
            .vat_atlases
            .insert(
                id.to_owned(),
                LoadedVatAtlas {
                    gpu_atlas,
                    gpu_mesh,
                    clips: asset.atlas.clips,
                    local_bounds,
                    color_bind_group,
                    shadow_bind_groups,
                },
            )
            .is_some();
        if replaced {
            self.vat_shadow_revision = self.vat_shadow_revision.wrapping_add(1);
            self.shadow_cache.invalidate_directional(false);
        }
        Ok(())
    }
    /// Return a sorted JSON array of `engine.vat_crowd@1` `atlas_asset` IDs referenced by
    /// `entities` that are not yet loaded in `SceneRenderer`.
    pub fn missing_vat_assets(&self, entities: &[RenderEntity]) -> String {
        let missing: BTreeSet<&str> = entities
            .iter()
            .filter_map(|e| e.vat_crowd.as_deref())
            .map(|c| c.atlas_asset.as_str())
            .filter(|id| !self.vat_atlases.contains_key(*id))
            .collect();
        serde_json::json!(missing).to_string()
    }
    /// Import one PNG/JPEG image in color and data representations. Replacement is atomic.
    pub fn import_texture(&mut self, asset_id: &str, bytes: &[u8]) -> Result<String, RenderError> {
        #[cfg(not(target_arch = "wasm32"))]
        let prepared = PreparedTexture::decode_base_only(bytes).map_err(error)?;
        #[cfg(target_arch = "wasm32")]
        let prepared = PreparedTexture::decode(bytes).map_err(error)?;
        self.import_prepared_texture(asset_id, prepared)
    }
    /// Decode a Radiance `.hdr` (RGBE) equirectangular environment, compute linear HDR
    /// spherical-harmonics irradiance and a GGX importance-sampled roughness mip chain,
    /// and upload as `Rgba16Float` (or RGBM `Rgba8Unorm` fallback on restricted adapters).
    pub fn admit_hdr_environment(&mut self, id: &str, bytes: &[u8]) -> Result<String, RenderError> {
        self.require_upload_idle()?;
        if id.len() != 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(error(
                "HDR environment ID must be a 64-character lowercase SHA-256 identifier",
            ));
        }
        let hdr = engine_assets::hdr::decode_hdr(bytes).map_err(error)?;
        if hdr.width != hdr.height * 2 || hdr.height < 2 {
            return Err(error(
                "HDR environment images require 2:1 equirectangular dimensions and height at least 2",
            ));
        }
        if hdr.width > self.max_dimension || hdr.height > self.max_dimension {
            return Err(error(
                "HDR environment exceeds this adapter's maximum texture dimension",
            ));
        }
        let (view, mip_levels, max_mip, gpu_bytes, rgbm_range, format_label) =
            if self.gpu_ibl.is_supported() && self.hdr_filterable {
                let (_mip_count, est_bytes) =
                    ibl::GpuIblPrefilterer::rgba16f_mip_chain_bytes(hdr.width, hdr.height);
                self.check_texture_budget(est_bytes, 3, Some(id))?;
                let (view, mip_count, gpu_bytes) =
                    self.gpu_ibl.prefilter_hdr(&self.device, &self.queue, &hdr);
                self.ibl_prefilters_executed += 1;
                self.gpu_ibl_prefilters += 1;
                (
                    view,
                    mip_count as usize,
                    mip_count.saturating_sub(1) as f32,
                    gpu_bytes,
                    0.0f32,
                    "Rgba16Float GPU compute GGX prefiltered HDR",
                )
            } else {
                let prefiltered = ibl::prefilter_ggx_equirect(&hdr);
                let mip_levels = prefiltered.levels.len();
                let max_mip = prefiltered.max_mip();
                let (view, gpu_bytes, rgbm_range, format_label) = if self.hdr_filterable {
                    let mips = prefiltered.to_rgba16f_mips();
                    let gpu_bytes: usize = mips.iter().map(|(_, _, data)| data.len()).sum();
                    self.check_texture_budget(gpu_bytes, 3, Some(id))?;
                    let view = texture_gpu::upload_rgba16f_mips(&self.device, &self.queue, &mips);
                    (view, gpu_bytes, 0.0f32, "Rgba16Float GGX prefiltered HDR")
                } else {
                    let range = prefiltered.peak_radiance().clamp(1.0, 1024.0);
                    let mips = prefiltered.to_rgbm_rgba8_mips(range);
                    let gpu_bytes: usize = mips.iter().map(|(_, _, data)| data.len()).sum();
                    self.check_texture_budget(gpu_bytes, 3, Some(id))?;
                    let view = texture_gpu::upload_rgba8_mips(
                        &self.device,
                        &self.queue,
                        &mips,
                        "Prefiltered HDR equirectangular environment (RGBM fallback)",
                    );
                    (
                        view,
                        gpu_bytes,
                        range,
                        "Rgba8Unorm RGBM GGX prefiltered HDR fallback",
                    )
                };
                self.ibl_prefilters_executed += 1;
                self.cpu_ibl_prefilters += 1;
                (
                    view,
                    mip_levels,
                    max_mip,
                    gpu_bytes,
                    rgbm_range,
                    format_label,
                )
            };
        let env = environment::analyze_hdr(&hdr, max_mip, rgbm_range);
        let sprite_nearest = texture_gpu::bind(
            &self.device,
            &self.texture_layout,
            &view,
            texture::Sampler::sprite(false),
        );
        let sprite_linear = texture_gpu::bind(
            &self.device,
            &self.texture_layout,
            &view,
            texture::Sampler::sprite(true),
        );
        let asset = TextureAsset {
            size: [hdr.width, hdr.height],
            environment: env,
            bytes: gpu_bytes,
            maps: GpuTexture {
                srgb: view.clone(),
                linear: view,
                sampler: texture_gpu::create_sampler(
                    &self.device,
                    texture::Sampler {
                        v: texture::Wrap::Clamp,
                        ..Default::default()
                    },
                    1,
                ),
            },
            prefiltered_env: None,
            lazy_ldr_cpu_fallback: None,
            #[cfg(not(target_arch = "wasm32"))]
            default_sampler: false,
            sprite_nearest,
            sprite_linear,
            last_used_frame: std::cell::Cell::new(self.texture_lru_clock),
        };
        let existing_id = self.textures.get_id(id);
        let bindless_view = asset.maps.linear.clone();
        let tex_handle = self.textures.insert(id.to_owned(), asset);
        let bindless_key = crate::bindless_textures::BindlessTextureKey::External(tex_handle.0);
        if existing_id.is_some() {
            let _ = self.bindless_textures.unregister_key(
                crate::bindless_textures::BindlessTextureKey::EnvPrefiltered(tex_handle.0),
            );
            if self
                .bindless_textures
                .update_with_flags(bindless_key, bindless_view.clone(), true, true)
                .is_none()
            {
                self.bindless_textures
                    .register_with_flags(bindless_key, bindless_view, true, true);
            }
        } else {
            self.bindless_textures
                .register_with_flags(bindless_key, bindless_view, true, true);
        }
        self.textures_generation = self.textures_generation.wrapping_add(1);
        self.material_alpha_test_generation = self.material_alpha_test_generation.wrapping_add(1);
        if let Some(old_handle) = existing_id {
            self.invalidate_materials_for_texture(old_handle);
        } else {
            self.note_material_cache_retained();
        }
        self.shadow_cache.invalidate_all();
        Ok(serde_json::json!({
            "asset_id": id,
            "width": hdr.width,
            "height": hdr.height,
            "mip_levels": mip_levels,
            "gpu_bytes": gpu_bytes,
            "format": format_label,
            "hdr": true,
            "prefiltered_ggx": true,
            "rgbm_range": rgbm_range,
            "warnings": []
        })
        .to_string())
    }
    pub fn import_prepared_texture(
        &mut self,
        asset_id: &str,
        prepared: PreparedTexture,
    ) -> Result<String, RenderError> {
        self.begin_texture_upload(asset_id, prepared)?;
        self.finish_upload_synchronously()
    }
    pub fn begin_texture_upload(
        &mut self,
        asset_id: &str,
        prepared: PreparedTexture,
    ) -> Result<(), RenderError> {
        self.require_upload_idle()?;
        if asset_id.len() != 64
            || !asset_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(error(
                "Texture asset ID must be a 64-character lowercase SHA-256 identifier",
            ));
        }
        let (width, height) = prepared.texture.dimensions();
        let mip_levels = prepared.texture.mip_levels();
        let has_alpha = prepared.texture.has_alpha();
        let (gpu_bytes, color_space) = match &prepared.texture {
            texture::DecodedTexture::Compressed(ktx2)
                if ktx2
                    .format
                    .supported_by_gpu(self.bc_textures_supported, self.etc2_textures_supported)
                    && ktx2.is_block_aligned() =>
            {
                (
                    ktx2.gpu_bytes(),
                    match ktx2.format {
                        engine_assets::moldpack::CompressedTextureFormat::Bc7RgbaUnormSrgb => {
                            "KTX2 BC7 sRGB compressed"
                        }
                        engine_assets::moldpack::CompressedTextureFormat::Bc1RgbaUnormSrgb => {
                            "KTX2 BC1 sRGB compressed"
                        }
                        engine_assets::moldpack::CompressedTextureFormat::Etc2Rgb8UnormSrgb => {
                            "KTX2 ETC2 sRGB compressed"
                        }
                        engine_assets::moldpack::CompressedTextureFormat::Etc2Rgb8Unorm => {
                            "KTX2 ETC2 linear compressed"
                        }
                        _ => "KTX2 BCn linear compressed",
                    },
                )
            }
            texture::DecodedTexture::Compressed(ktx2) => {
                let fallback_bytes: usize = ktx2
                    .levels
                    .iter()
                    .map(|m| m.width as usize * m.height as usize * 4)
                    .sum();
                (
                    fallback_bytes * if self.view_formats_supported { 1 } else { 2 },
                    "KTX2 CPU RGBA8 fallback",
                )
            }
            texture::DecodedTexture::Rgba(image) => (
                image.bytes() * if self.view_formats_supported { 1 } else { 2 },
                if self.view_formats_supported {
                    "sRGB + linear view aliasing (single texture)"
                } else {
                    "sRGB color + linear data copies"
                },
            ),
        };
        self.check_texture_budget(gpu_bytes, 3, Some(asset_id))?;
        let effective_max_dim = self
            .max_dimension
            .min(self.resource_limits.max_texture_dimension);
        if width > effective_max_dim || height > effective_max_dim {
            return Err(error(format!(
                "Texture ({width}x{height}) exceeds active maximum dimension {effective_max_dim} (adapter max {}); raise [limits] max_texture_dimension in engine.toml if supported by your GPU",
                self.max_dimension
            )));
        }
        let metadata = serde_json::json!({"asset_id":asset_id,"width":width,"height":height,"mip_levels":mip_levels,"gpu_bytes":gpu_bytes,"color_space":color_space,"has_alpha":has_alpha,"compressed":prepared.is_compressed(),"warnings":[]}).to_string();
        let retain_cpu_ldr_fallback = !self.gpu_ibl.is_supported() || cfg!(target_arch = "wasm32");
        self.pending_upload = Some(
            upload::PendingUpload::texture(
                asset_id,
                metadata,
                prepared,
                self.view_formats_supported,
                self.bc_textures_supported,
                self.etc2_textures_supported,
                retain_cpu_ldr_fallback,
            )
            .map_err(error)?,
        );
        Ok(())
    }

    /// Lazily prefilter a 2:1 LDR equirectangular texture ONLY when bound to
    /// `environment_lighting` or `reflection_probe`. Non-IBL 2:1 textures (UI banners,
    /// sprite sheets, trim sheets) never pay GGX prefiltering or SH integration costs.
    pub(super) fn ensure_ldr_environment_ready(
        &mut self,
        texture_id: &str,
    ) -> Result<(), RenderError> {
        let Some(tex_handle) = self.textures.get_id(texture_id) else {
            return Ok(());
        };
        {
            let asset = self.textures.by_id(tex_handle);
            if !asset.environment.equirectangular
                || asset.environment.prefiltered_ggx
                || asset.prefiltered_env.is_some()
            {
                return Ok(());
            }
        }
        if self.gpu_ibl.is_supported() {
            let (src_srgb, size, cpu_fallback) = {
                let asset = self.textures.by_id_mut(tex_handle);
                (
                    asset.maps.srgb.clone(),
                    asset.size,
                    asset.lazy_ldr_cpu_fallback.take(),
                )
            };
            let (view, max_mip, gpu_sh) =
                self.gpu_ibl
                    .prefilter_ldr_from_view(&self.device, &self.queue, &src_srgb, size);
            let coeffs = if let Some(coeffs) = gpu_sh {
                coeffs
            } else if let Some(fallback) = cpu_fallback {
                let (width, height, rgba) = match fallback {
                    LazyLdrEnvSource::Rgba {
                        width,
                        height,
                        rgba,
                    } => (width, height, rgba),
                    LazyLdrEnvSource::Ktx2 { format, mip0 } => (
                        mip0.width,
                        mip0.height,
                        engine_assets::moldpack::decode_ktx2_mip_to_rgba8(format, &mip0)
                            .map_err(error)?,
                    ),
                };
                let env_img = texture::Image {
                    levels: vec![texture::Mip {
                        width,
                        height,
                        rgba,
                    }],
                    mip_count: 1,
                    has_alpha: false,
                };
                environment::analyze(&env_img).coefficients
            } else {
                [[0.0; 4]; 9]
            };
            let asset = self.textures.by_id_mut(tex_handle);
            asset.environment.coefficients = coeffs;
            asset.prefiltered_env = Some((view, max_mip));
            self.ibl_prefilters_executed += 1;
            self.gpu_ibl_prefilters += 1;
            self.invalidate_materials_for_texture(tex_handle);
        } else {
            let Some(fallback) = self
                .textures
                .by_id_mut(tex_handle)
                .lazy_ldr_cpu_fallback
                .take()
            else {
                return Ok(());
            };
            let (width, height, rgba) = match fallback {
                LazyLdrEnvSource::Rgba {
                    width,
                    height,
                    rgba,
                } => (width, height, rgba),
                LazyLdrEnvSource::Ktx2 { format, mip0 } => (
                    mip0.width,
                    mip0.height,
                    engine_assets::moldpack::decode_ktx2_mip_to_rgba8(format, &mip0)
                        .map_err(error)?,
                ),
            };
            let env_img = texture::Image {
                levels: vec![texture::Mip {
                    width,
                    height,
                    rgba,
                }],
                mip_count: 1,
                has_alpha: false,
            };
            let analyzed = environment::analyze(&env_img);
            let prefiltered =
                ibl::prefilter_ggx_equirect_rgba8(width, height, &env_img.levels[0].rgba)
                    .map_err(error)?;
            let mips = prefiltered.to_srgb_rgba8_mips();
            let max_mip = mips.len().saturating_sub(1) as f32;
            let view = texture_gpu::upload_srgb_rgba8_mips(
                &self.device,
                &self.queue,
                &mips,
                "Prefiltered LDR equirectangular environment",
            );
            let asset = self.textures.by_id_mut(tex_handle);
            asset.environment.coefficients = analyzed.coefficients;
            asset.prefiltered_env = Some((view, max_mip));
            self.ibl_prefilters_executed += 1;
            self.cpu_ibl_prefilters += 1;
            self.invalidate_materials_for_texture(tex_handle);
        }
        Ok(())
    }

    pub(super) fn ensure_scene_environments_ready(
        &mut self,
        entities: &[RenderEntity],
    ) -> Result<(), RenderError> {
        let mut pending: Vec<String> = Vec::new();
        for entity in entities {
            if let Some(env) = &entity.environment_lighting {
                let needs = self.textures.get(&env.texture).is_some_and(|a| {
                    a.environment.equirectangular
                        && !a.environment.prefiltered_ggx
                        && a.prefiltered_env.is_none()
                });
                if needs && !pending.iter().any(|id| id == &env.texture) {
                    pending.push(env.texture.clone());
                }
            }
            if let Some(probe) = &entity.reflection_probe {
                let needs = self.textures.get(&probe.texture).is_some_and(|a| {
                    a.environment.equirectangular
                        && !a.environment.prefiltered_ggx
                        && a.prefiltered_env.is_none()
                });
                if needs && !pending.iter().any(|id| id == &probe.texture) {
                    pending.push(probe.texture.clone());
                }
            }
        }
        for id in pending {
            self.ensure_ldr_environment_ready(&id)?;
        }
        Ok(())
    }
    /// Typed reference sets for native hosts to avoid JSON serialize/parse
    /// round-trips on every simulation tick.
    pub fn render_asset_refs(
        &self,
        entities: &[RenderEntity],
        particle_textures: Vec<String>,
    ) -> RenderAssetRefs {
        let mut meshes = self.mesh_lod_references(entities);
        meshes.extend(entities.iter().flat_map(|e| {
            e.instance_set
                .iter()
                .map(|s| s.mesh.clone())
                .chain(e.instance_burst.iter().map(|s| s.mesh.clone()))
        }));
        let instance_tables: BTreeSet<String> = entities
            .iter()
            .filter_map(|e| e.instance_set.as_ref().map(|s| s.table.clone()))
            .collect();
        let mut textures: BTreeSet<String> = entities
            .iter()
            .flat_map(|e| {
                [
                    e.color_texture.as_ref(),
                    e.environment_lighting.as_ref().map(|v| &v.texture),
                    e.reflection_probe.as_ref().map(|v| &v.texture),
                    e.lightmap.as_ref().map(|v| &v.texture),
                    e.decal.as_ref().map(|v| &v.texture),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.normal_texture.as_ref()),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.metallic_roughness_texture.as_ref()),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.emissive_texture.as_ref()),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.occlusion_texture.as_ref()),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.toon.as_ref())
                        .and_then(|t| t.palette.as_ref()),
                    e.light2d_receiver
                        .as_ref()
                        .and_then(|r| r.normal_texture.as_ref()),
                    e.light2d_receiver
                        .as_ref()
                        .and_then(|r| r.emissive_texture.as_ref()),
                    e.sprite.as_ref().map(|s| &s.texture),
                    e.tilemap.as_ref().map(|m| &m.texture),
                    e.gpu_particle_emitter
                        .as_ref()
                        .and_then(|s| s.texture.as_ref())
                        .map(|t| &t.asset),
                ]
            })
            .flatten()
            .cloned()
            .collect();
        textures.extend(particle_textures);
        textures.extend(
            self.sprite_batches
                .batches
                .iter()
                .map(|batch| batch.texture.clone()),
        );
        textures.extend(self.lut_textures(entities));
        let programs = self.program_ids(entities);
        let cache = self.programs.borrow();
        for id in &programs {
            if let Some(program) = cache.programs.get(id) {
                textures.extend(
                    program
                        .compiled
                        .texture_bindings
                        .iter()
                        .map(|texture| texture.asset.clone()),
                );
            }
        }
        textures.extend(
            entities
                .iter()
                .filter_map(|e| e.terrain.as_ref())
                .flat_map(|t| t.layers.iter())
                .filter_map(|l| l.texture.as_ref())
                .map(|t| t.asset.clone()),
        );
        RenderAssetRefs {
            instance_tables,
            meshes,
            programs,
            textures,
        }
    }
    /// Reference sets let the host retain old + candidate assets during admission,
    /// then release unreachable GPU/CPU caches after commit or cancellation.
    pub fn render_asset_ids(
        &self,
        entities: &[RenderEntity],
        particle_textures: Vec<String>,
    ) -> String {
        let refs = self.render_asset_refs(entities, particle_textures);
        serde_json::to_string(&refs).unwrap_or_else(|_| "{}".into())
    }

    /// Retained CPU/GPU payload charge, excluding allocator/driver overhead.
    pub fn resource_bytes(&self, kind: &str, id: &str) -> usize {
        match kind {
            "mesh" => self
                .assets
                .get(id)
                .map_or(0, |a| a.resident_bytes + a.texture_bytes),
            "texture" => self.textures.get(id).map_or(0, |a| a.bytes),
            "instance_table" => {
                self.instance_tables
                    .get(id)
                    .map_or(0, |t| t.records.len() * 40 + 40)
                    + self
                        .instance_sets
                        .values()
                        .filter(|c| c.table == id)
                        .map(|c| c.bytes)
                        .sum::<usize>()
            }
            "material_program" => self
                .programs
                .borrow()
                .programs
                .get(id)
                .map_or(0, |p| p.bytes),
            _ => 0,
        }
    }

    pub fn retain_render_asset_refs(
        &mut self,
        references: &RenderAssetRefs,
    ) -> Result<(), RenderError> {
        if references
            .meshes
            .iter()
            .chain(&references.textures)
            .chain(&references.programs)
            .chain(&references.instance_tables)
            .any(|id| {
                id.len() != 64
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        {
            return Err(error("Invalid content-addressed asset reference"));
        }
        self.materials.clear();
        self.material_table.clear();
        self.skin_pool.clear();
        self.morph_pool.clear();
        self.morph_gpu.clear_tables();
        self.skin_pool_generation = self.skin_pool_generation.wrapping_add(1);
        self.morph_pool_generation = self.morph_pool_generation.wrapping_add(1);
        self.morph_data_revision = self.morph_data_revision.wrapping_add(1);
        self.geometry_generation = self.geometry_generation.wrapping_add(1);
        self.material_alpha_test_generation = self.material_alpha_test_generation.wrapping_add(1);
        self.instance_set_generation = self.instance_set_generation.wrapping_add(1);
        self.opaque_bundles.invalidate();
        self.shadow_cache.invalidate_all();
        if let Some(culler) = &mut self.gpu_cull {
            culler.invalidate_cached_dispatch();
        }
        let mut programs = self.programs.borrow_mut();
        programs.epoch = programs.epoch.wrapping_add(1);
        // Pending reservations remain until their owned futures settle, even after cancellation.
        programs
            .programs
            .retain(|id, _| references.programs.contains(id));
        drop(programs);
        self.instance_tables
            .retain(|id, _| references.instance_tables.contains(id));
        self.instance_sets.retain(|_, c| {
            references.instance_tables.contains(&c.table) && references.meshes.contains(&c.mesh)
        });
        let removed_mesh_handles: Vec<MeshId> = self
            .assets
            .iter()
            .filter(|(id, _)| !references.meshes.contains(*id))
            .filter_map(|(id, _)| self.assets.get_id(id))
            .collect();
        let mega = &mut self.mega_buffer;
        self.assets.retain(|id, asset| {
            let keep = references.meshes.contains(id);
            if !keep {
                for part in &mut asset.parts {
                    if let Some(alloc) = part.mega_alloc.take() {
                        mega.free(alloc);
                    }
                }
            }
            keep
        });
        for mesh_id in removed_mesh_handles {
            self.bindless_textures.unregister_mesh(mesh_id.0);
        }
        let prev_textures = self.textures.len();
        let removed_texture_handles: Vec<TextureId> = self
            .textures
            .iter()
            .filter(|(id, _)| !references.textures.contains(*id))
            .filter_map(|(id, _)| self.textures.get_id(id))
            .collect();
        self.textures
            .retain(|id, _| references.textures.contains(id));
        if self.textures.is_empty() && self.assets.is_empty() {
            self.bindless_textures.clear();
        } else {
            for handle in removed_texture_handles {
                self.bindless_textures.unregister(handle.0);
            }
        }
        if self.textures.len() != prev_textures {
            self.textures_generation = self.textures_generation.wrapping_add(1);
        }
        Ok(())
    }
    pub fn retain_render_assets(&mut self, references_json: &str) -> Result<(), RenderError> {
        if references_json.len() > 1024 * 1024 {
            return Err(error("Asset references exceed 1 MiB"));
        }
        let references: RenderAssetRefs = serde_json::from_str(references_json).map_err(error)?;
        self.retain_render_asset_refs(&references)
    }
    /// Surgically remove only cached material bind groups referencing `handle`.
    /// Unrelated materials stay resident and skip redundant `wgpu::BindGroup` rebuilds.
    pub(super) fn invalidate_materials_for_texture(&mut self, handle: TextureId) -> usize {
        self.invalidate_materials_for_textures(&[handle])
    }

    pub(super) fn invalidate_materials_for_textures(&mut self, handles: &[TextureId]) -> usize {
        if handles.is_empty() {
            return 0;
        }
        let before = self.materials.len();
        if before == 0 {
            return 0;
        }
        self.materials
            .retain(|key| !handles.iter().any(|&h| key.references_texture(h)));
        let after = self.materials.len();
        let removed = before.saturating_sub(after);
        self.material_cache_surgical_invalidations = self
            .material_cache_surgical_invalidations
            .saturating_add(removed as u64);
        self.material_cache_retained_on_update = self
            .material_cache_retained_on_update
            .saturating_add(after as u64);
        removed
    }

    /// Surgically remove only cached material bind groups referencing embedded textures of `mesh_id`.
    pub(super) fn invalidate_materials_for_mesh(&mut self, mesh_id: MeshId) -> usize {
        let before = self.materials.len();
        if before == 0 {
            return 0;
        }
        self.materials.retain(|key| !key.references_mesh(mesh_id));
        let after = self.materials.len();
        let removed = before.saturating_sub(after);
        self.material_cache_surgical_invalidations = self
            .material_cache_surgical_invalidations
            .saturating_add(removed as u64);
        self.material_cache_retained_on_update = self
            .material_cache_retained_on_update
            .saturating_add(after as u64);
        removed
    }

    /// Record that a brand-new asset publication retained all currently cached material bind groups.
    pub(super) fn note_material_cache_retained(&mut self) {
        let retained = self.materials.len();
        if retained > 0 {
            self.material_cache_retained_on_update = self
                .material_cache_retained_on_update
                .saturating_add(retained as u64);
        }
    }

    pub fn remove_texture(&mut self, asset_id: &str) {
        let existing_id = self.textures.get_id(asset_id);
        if self.textures.remove(asset_id).is_some() {
            if let Some(old_handle) = existing_id {
                self.bindless_textures.unregister(old_handle.0);
                self.invalidate_materials_for_texture(old_handle);
            }
            self.textures_generation = self.textures_generation.wrapping_add(1);
            self.material_alpha_test_generation =
                self.material_alpha_test_generation.wrapping_add(1);
            self.opaque_bundles.invalidate();
            self.shadow_cache.invalidate_all();
        }
    }
    pub fn missing_textures(
        &self,
        entities: &[RenderEntity],
        particle_textures: Vec<String>,
    ) -> String {
        let mut missing: BTreeSet<String> = entities
            .iter()
            .flat_map(|e| {
                [
                    e.color_texture.as_ref(),
                    e.environment_lighting.as_ref().map(|v| &v.texture),
                    e.reflection_probe.as_ref().map(|v| &v.texture),
                    e.lightmap.as_ref().map(|v| &v.texture),
                    e.decal.as_ref().map(|v| &v.texture),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.normal_texture.as_ref()),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.metallic_roughness_texture.as_ref()),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.emissive_texture.as_ref()),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.occlusion_texture.as_ref()),
                    e.material_features
                        .as_ref()
                        .and_then(|m| m.toon.as_ref())
                        .and_then(|t| t.palette.as_ref()),
                    e.light2d_receiver
                        .as_ref()
                        .and_then(|r| r.normal_texture.as_ref()),
                    e.light2d_receiver
                        .as_ref()
                        .and_then(|r| r.emissive_texture.as_ref()),
                    e.sprite.as_ref().map(|s| &s.texture),
                    e.tilemap.as_ref().map(|m| &m.texture),
                    e.gpu_particle_emitter
                        .as_ref()
                        .and_then(|s| s.texture.as_ref())
                        .map(|t| &t.asset),
                ]
                .into_iter()
                .flatten()
            })
            .filter(|id| !self.textures.contains_key(id))
            .cloned()
            .collect();
        missing.extend(
            entities
                .iter()
                .filter_map(|e| e.terrain.as_ref())
                .flat_map(|t| t.layers.iter())
                .filter_map(|l| l.texture.as_ref())
                .map(|t| t.asset.clone())
                .filter(|id| !self.textures.contains_key(id)),
        );
        missing.extend(
            particle_textures
                .into_iter()
                .filter(|id| !self.textures.contains_key(id)),
        );
        missing.extend(
            self.sprite_batches
                .batches
                .iter()
                .map(|batch| &batch.texture)
                .filter(|id| !self.textures.contains_key(id.as_str()))
                .cloned(),
        );
        missing.extend(
            self.lut_textures(entities)
                .into_iter()
                .filter(|id| !self.textures.contains_key(id)),
        );
        let programs = self.programs.borrow();
        for id in self.program_ids(entities) {
            if let Some(program) = programs.programs.get(&id) {
                missing.extend(
                    program
                        .compiled
                        .texture_bindings
                        .iter()
                        .filter(|texture| !self.textures.contains_key(&texture.asset))
                        .map(|texture| texture.asset.clone()),
                );
            }
        }
        serde_json::json!(missing).to_string()
    }
    pub fn remove_mesh(&mut self, asset_id: &str) {
        let existing_id = self.assets.get_id(asset_id);
        self.instance_sets.retain(|_, c| c.mesh != asset_id);
        if let Some(mesh_id) = existing_id {
            self.bindless_textures.unregister_mesh(mesh_id.0);
            self.invalidate_materials_for_mesh(mesh_id);
        }
        if let Some(mut removed) = self.assets.remove(asset_id) {
            self.free_asset_mega_allocations(&mut removed);
        }
        self.geometry_generation = self.geometry_generation.wrapping_add(1);
        self.instance_set_generation = self.instance_set_generation.wrapping_add(1);
        self.opaque_bundles.invalidate();
        self.shadow_cache.invalidate_all();
        if let Some(culler) = &mut self.gpu_cull {
            culler.invalidate_cached_dispatch();
        }
    }
    /// Validate dormant authored mesh effects too, before a future burst can reveal an unsupported asset.
    pub fn validate_particle_mesh_assets(&self, ids: &[String]) -> Result<(), RenderError> {
        for id in ids {
            let asset = self
                .assets
                .get(id)
                .ok_or_else(|| error("Mesh particle asset is not loaded"))?;
            if !asset.skins.is_empty()
                || asset
                    .parts
                    .iter()
                    .any(|part| !part.morph_targets.is_empty())
            {
                return Err(error(
                    "Mesh particles require static unskinned geometry without morph targets",
                ));
            }
            if asset
                .parts
                .iter()
                .map(|part| part.count as usize / 3)
                .sum::<usize>()
                > 131072
            {
                return Err(error("Mesh particle asset exceeds 131072 triangles"));
            }
        }
        Ok(())
    }
    pub fn missing_assets(&self, entities: &[RenderEntity]) -> String {
        let missing: BTreeSet<String> = entities
            .iter()
            .flat_map(|e| {
                e.mesh_id
                    .iter()
                    .chain(e.instance_set.iter().map(|s| &s.mesh))
                    .chain(e.instance_burst.iter().map(|s| &s.mesh))
            })
            .filter(|id| !self.assets.contains_key(id))
            .cloned()
            .collect();
        serde_json::json!(missing).to_string()
    }
    /// Short-circuiting zero-JSON check equivalent to `missing_assets`, `missing_textures`
    /// (entity/terrain/LUT/program textures), `missing_material_programs`,
    /// `missing_instance_tables`, and `!render_pipeline_ready`.
    pub fn has_missing_resources(&self, entities: &[RenderEntity]) -> bool {
        for e in entities {
            if e.mesh_id
                .as_deref()
                .is_some_and(|id| !self.assets.contains_key(id))
                || e.instance_set
                    .as_ref()
                    .is_some_and(|s| !self.assets.contains_key(&s.mesh))
                || e.instance_burst
                    .as_ref()
                    .is_some_and(|s| !self.assets.contains_key(&s.mesh))
            {
                return true;
            }
            if e.instance_set
                .as_ref()
                .is_some_and(|s| !self.instance_tables.contains_key(&s.table))
            {
                return true;
            }
            if e.vat_crowd
                .as_ref()
                .is_some_and(|c| !self.vat_atlases.contains_key(&c.atlas_asset))
            {
                return true;
            }
            let entity_textures = [
                e.color_texture.as_deref(),
                e.environment_lighting.as_ref().map(|v| v.texture.as_str()),
                e.reflection_probe.as_ref().map(|v| v.texture.as_str()),
                e.lightmap.as_ref().map(|v| v.texture.as_str()),
                e.decal.as_ref().map(|v| v.texture.as_str()),
                e.material_features
                    .as_ref()
                    .and_then(|m| m.normal_texture.as_deref()),
                e.material_features
                    .as_ref()
                    .and_then(|m| m.metallic_roughness_texture.as_deref()),
                e.material_features
                    .as_ref()
                    .and_then(|m| m.emissive_texture.as_deref()),
                e.material_features
                    .as_ref()
                    .and_then(|m| m.occlusion_texture.as_deref()),
                e.material_features
                    .as_ref()
                    .and_then(|m| m.toon.as_ref())
                    .and_then(|t| t.palette.as_deref()),
                e.light2d_receiver
                    .as_ref()
                    .and_then(|r| r.normal_texture.as_deref()),
                e.light2d_receiver
                    .as_ref()
                    .and_then(|r| r.emissive_texture.as_deref()),
                e.sprite.as_ref().map(|s| s.texture.as_str()),
                e.tilemap.as_ref().map(|m| m.texture.as_str()),
                e.gpu_particle_emitter
                    .as_ref()
                    .and_then(|s| s.texture.as_ref())
                    .map(|t| t.asset.as_str()),
            ];
            if entity_textures
                .into_iter()
                .flatten()
                .any(|id| !self.textures.contains_key(id))
            {
                return true;
            }
            if let Some(terrain) = &e.terrain
                && terrain
                    .layers
                    .iter()
                    .filter_map(|l| l.texture.as_ref())
                    .any(|t| !self.textures.contains_key(&t.asset))
            {
                return true;
            }
        }
        if self
            .sprite_batches
            .batches
            .iter()
            .any(|batch| !self.textures.contains_key(&batch.texture))
        {
            return true;
        }
        {
            let cache = self.render_cache.borrow();
            let programs = self.programs.borrow();
            let check_program = |id: &str| -> bool {
                match programs.programs.get(id) {
                    None => true,
                    Some(program) => program
                        .compiled
                        .texture_bindings
                        .iter()
                        .any(|texture| !self.textures.contains_key(&texture.asset)),
                }
            };
            for e in entities {
                if let Some(surface) = &e.surface
                    && check_program(&surface.program)
                {
                    return true;
                }
                if let Some(pipeline) = &e.render_pipeline {
                    if let Some(lut) = &pipeline.post.lut
                        && lut.texture_ids().any(|id| !self.textures.contains_key(id))
                    {
                        return true;
                    }
                    if pipeline
                        .post
                        .effects
                        .iter()
                        .any(|s| check_program(&s.program))
                    {
                        return true;
                    }
                }
            }
            if let Some(lut) = &cache.manual.post.lut
                && lut.texture_ids().any(|id| !self.textures.contains_key(id))
            {
                return true;
            }
            if cache
                .manual
                .post
                .effects
                .iter()
                .any(|s| check_program(&s.program))
            {
                return true;
            }
        }
        !self.render_pipeline_ready(entities)
    }
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.offscreen_output.is_some() {
            capture::dimensions([width, height])?;
        }
        if width == 0 || height == 0 {
            return Ok(());
        }
        if width > self.max_dimension || height > self.max_dimension {
            return Err(error(format!(
                "Canvas exceeds adapter limit {}",
                self.max_dimension
            )));
        }
        if self.config.width != width || self.config.height != height {
            // Rebuild only previously admitted descriptors. Stage every target
            // before replacing the current dimensions or invalidating preparation.
            let surface = [width, height];
            let mut cache = self.render_cache.borrow_mut();
            let retained: u64 = cache.prepared.iter().map(|entry| entry.bytes).sum();
            let requested = cache
                .prepared
                .iter()
                .try_fold(0u64, |sum, previous| {
                    post::validate_allocation(&previous.key.resized(surface), self.max_dimension)
                        .map(|bytes| sum + bytes)
                })
                .map_err(error)?;
            if retained + cache.pending_bytes + requested > post::MAX_TARGET_BYTES * 2 {
                return Err(error(
                    "Resizing staged and retained targets would exceed 512 MiB",
                ));
            }
            let mut prepared = Vec::new();
            for previous in &cache.prepared {
                prepared.push(Rc::new(
                    post::prepare(
                        &self.device,
                        &self.post_passes,
                        previous.key.resized(surface),
                        self.max_dimension,
                    )
                    .map_err(error)?,
                ));
            }
            for candidate in &prepared {
                cache.note_allocation(candidate.bytes);
            }
            cache.prepared = prepared;
            cache.active_key = cache.active_key.resized(surface);
            cache.manual_key = cache.manual_key.resized(surface);
            cache.generation = cache.generation.wrapping_add(1);
            drop(cache);
            self.config.width = width;
            self.config.height = height;
            self.surface_generation = self.surface_generation.wrapping_add(1);
            self.opaque_bundles.invalidate();
            self.active_view_size = self.primary_resolution().internal;
            if let Some(surface) = &self.surface {
                surface.configure(&self.device, &self.config);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if self.offscreen_output.is_some() {
                self.offscreen_output = Some(capture::target(&self.device, [width, height]));
                self.offscreen_ready = false;
            }
            self.update_camera();
        }
        Ok(())
    }
    /// Configure active GPU/CPU resource budgets (from `engine.toml` `[limits]` or host presets).
    pub fn set_resource_limits(
        &mut self,
        limits: engine_model::ResourceLimits,
    ) -> Result<(), RenderError> {
        limits.validate().map_err(error)?;
        self.resource_limits = limits;
        Ok(())
    }

    /// Return the renderer's active resource budgets.
    pub fn resource_limits(&self) -> engine_model::ResourceLimits {
        self.resource_limits
    }

    pub(super) fn check_texture_budget(
        &mut self,
        additional: usize,
        bindings: usize,
        keep_id: Option<&str>,
    ) -> Result<(), RenderError> {
        let budget = self.resource_limits.texture_cache_bytes();
        let max_bindings = self.resource_limits.max_material_bindings as usize;
        // Include replaced entries: old resources stay alive until the new import is complete.
        let mut current: usize = self.textures.values().map(|a| a.bytes).sum::<usize>()
            + self.assets.values().map(|a| a.texture_bytes).sum::<usize>();
        let mut current_bindings = self.textures.len() * 3
            + self
                .assets
                .values()
                .map(|a| a.textures.len())
                .sum::<usize>();

        if self.resource_limits.lru_evict_textures
            && (additional.saturating_add(current) > budget
                || bindings.saturating_add(current_bindings) > max_bindings)
        {
            // Evict least-recently-used inactive external textures (never those drawn this frame
            // or the texture currently being replaced).
            let mut candidates: Vec<(u64, String, usize)> = self
                .textures
                .iter()
                .filter(|(id, asset)| {
                    keep_id.is_none_or(|keep| id.as_str() != keep)
                        && asset.last_used_frame.get() < self.texture_lru_clock
                })
                .map(|(id, asset)| (asset.last_used_frame.get(), id.clone(), asset.bytes))
                .collect();
            candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut evicted_handles = Vec::new();
            for (_, id, bytes) in candidates {
                if additional.saturating_add(current) <= budget
                    && bindings.saturating_add(current_bindings) <= max_bindings
                {
                    break;
                }
                let old_handle = self.textures.get_id(&id);
                if self.textures.remove(&id).is_some() {
                    if let Some(handle) = old_handle {
                        evicted_handles.push(handle);
                    }
                    current = current.saturating_sub(bytes);
                    current_bindings = current_bindings.saturating_sub(3);
                    self.texture_lru_evictions = self.texture_lru_evictions.saturating_add(1);
                }
            }
            if !evicted_handles.is_empty() {
                for &handle in &evicted_handles {
                    self.bindless_textures.unregister(handle.0);
                }
                self.textures_generation = self.textures_generation.wrapping_add(1);
                self.material_alpha_test_generation =
                    self.material_alpha_test_generation.wrapping_add(1);
                self.invalidate_materials_for_textures(&evicted_handles);
                self.shadow_cache.invalidate_all();
            }
        }

        if additional.saturating_add(current) > budget {
            return Err(error(format!(
                "Texture GPU cache including staged replacement ({:.1} MiB) exceeds {} MiB limit; raise [limits] texture_cache_mb or preset = \"desktop\" / \"high\" in engine.toml, or remove unused assets",
                additional.saturating_add(current) as f64 / (1024.0 * 1024.0),
                self.resource_limits.texture_cache_mb
            )));
        }
        if bindings.saturating_add(current_bindings) > max_bindings {
            return Err(error(format!(
                "Texture cache including staged import ({}) exceeds {max_bindings} material bindings; raise [limits] max_material_bindings in engine.toml",
                bindings.saturating_add(current_bindings)
            )));
        }
        Ok(())
    }
    fn external_texture(&self, id: Option<&str>) -> Result<TextureKey, RenderError> {
        match id {
            Some(id) => match self.textures.get_id(id) {
                Some(handle) => {
                    self.textures
                        .by_id(handle)
                        .last_used_frame
                        .set(self.texture_lru_clock);
                    Ok(TextureKey::External(handle))
                }
                None => Err(texture_not_loaded_error(id)),
            },
            None => Ok(TextureKey::White),
        }
    }
    fn texture_maps(&self, key: TextureKey) -> &GpuTexture {
        match key {
            TextureKey::White => &self.white_texture,
            TextureKey::External(id) => {
                let asset = self.textures.by_id(id);
                asset.last_used_frame.set(self.texture_lru_clock);
                &asset.maps
            }
            TextureKey::Embedded(id, index) => &self.assets.by_id(id).textures[&(index as usize)],
            TextureKey::View(id) => &self.view_textures[id.0 as usize].1,
        }
    }
    #[inline]
    pub(super) fn materials_all_admitted(&self, used: &FastSet<MaterialKey>) -> bool {
        self.materials.len() == used.len()
            && used.iter().all(|key| self.materials.contains_key(key))
    }

    /// Ensure linear views and lazy prefiltered LDR environment slots are registered in
    /// `bindless_textures` for a single PBR material before building a `GpuMaterialEntry`.
    pub(super) fn prepare_bindless_material_textures(&mut self, mat: &MaterialKey) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = mat;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !self.bindless_textures.is_enabled() || !self.material_table.is_supported() {
                return;
            }
            if mat.program.is_some()
                || mat.parameters[4] == 2.0f32.to_bits()
                || mat.parameters[9] != 0
            {
                return;
            }
            use crate::bindless_textures::BindlessTextureKey;
            for linear_tex in [mat.textures[1], mat.textures[2], mat.textures[4]] {
                if let TextureKey::External(id) = linear_tex {
                    let asset = self.textures.by_id(id);
                    if asset.default_sampler {
                        let _ = self
                            .bindless_textures
                            .ensure_linear_view(BindlessTextureKey::External(id.0), || {
                                asset.maps.linear.clone()
                            });
                    }
                }
            }
            if let TextureKey::External(id) = mat.environment_texture {
                let asset = self.textures.by_id(id);
                if let Some((view, _)) = &asset.prefiltered_env {
                    let env_key = BindlessTextureKey::EnvPrefiltered(id.0);
                    if self.bindless_textures.slot_for_key(env_key).is_none() {
                        let _ = self.bindless_textures.register_with_flags(
                            env_key,
                            view.clone(),
                            false,
                            false,
                        );
                    }
                }
            }
        }
    }

    /// Ensure linear views and lazy prefiltered LDR environment slots are registered in
    /// `bindless_textures` for all PBR batches before building `GpuMaterialEntry` records.
    pub(super) fn prepare_bindless_texture_slots(&mut self, batches: &[Batch]) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = batches;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !self.bindless_textures.is_enabled() || !self.material_table.is_supported() {
                return;
            }
            for batch in batches {
                if batch.blended
                    || batch.has_splatmap
                    || matches!(batch.geometry, Geometry::Terrain(..))
                {
                    continue;
                }
                self.prepare_bindless_material_textures(&batch.material);
            }
        }
    }

    #[inline]
    fn bindless_key_for_texture(
        &self,
        tex: TextureKey,
    ) -> Option<crate::bindless_textures::BindlessTextureKey> {
        use crate::bindless_textures::BindlessTextureKey;
        match tex {
            TextureKey::External(id) => Some(BindlessTextureKey::External(id.0)),
            TextureKey::Embedded(mesh_id, idx) => {
                Some(BindlessTextureKey::Embedded(mesh_id.0, idx))
            }
            TextureKey::White | TextureKey::View(_) => None,
        }
    }

    #[inline]
    fn bindless_key_for_environment(
        &self,
        tex: TextureKey,
    ) -> Option<crate::bindless_textures::BindlessTextureKey> {
        use crate::bindless_textures::BindlessTextureKey;
        match tex {
            TextureKey::External(id) => {
                if self.textures.by_id(id).prefiltered_env.is_some() {
                    Some(BindlessTextureKey::EnvPrefiltered(id.0))
                } else {
                    Some(BindlessTextureKey::External(id.0))
                }
            }
            _ => None,
        }
    }

    pub(super) fn build_gpu_material_entry(
        &self,
        key: &MaterialKey,
    ) -> crate::material_table::GpuMaterialEntry {
        use crate::material_table::*;
        let resolve = |tex: TextureKey| -> (u32, bool, bool) {
            let Some(bkey) = self.bindless_key_for_texture(tex) else {
                return (
                    crate::bindless_textures::FALLBACK_TEXTURE_SLOT,
                    false,
                    false,
                );
            };
            match self.bindless_textures.slot_for_key(bkey) {
                Some(slot) => (slot, true, self.bindless_textures.needs_srgb_decode(bkey)),
                None => (
                    crate::bindless_textures::FALLBACK_TEXTURE_SLOT,
                    false,
                    false,
                ),
            }
        };
        let (base_slot, has_base, srgb_base) = resolve(key.textures[0]);
        let (norm_slot, has_norm, _) = resolve(key.textures[1]);
        let (mr_slot, has_mr, _) = resolve(key.textures[2]);
        let (emis_slot, has_emis, srgb_emis) = resolve(key.textures[3]);
        let (occ_slot, has_occ, _) = resolve(key.textures[4]);
        let (lm_slot, has_lm, srgb_lm) = resolve(key.lightmap_texture);
        let (env_slot, has_env, srgb_env) =
            match self.bindless_key_for_environment(key.environment_texture) {
                Some(ekey) => match self.bindless_textures.slot_for_key(ekey) {
                    Some(slot) => (slot, true, self.bindless_textures.needs_srgb_decode(ekey)),
                    None => (
                        crate::bindless_textures::FALLBACK_TEXTURE_SLOT,
                        false,
                        false,
                    ),
                },
                None => (
                    crate::bindless_textures::FALLBACK_TEXTURE_SLOT,
                    false,
                    false,
                ),
            };
        let mut flags = 0u32;
        if has_base {
            flags |= MATERIAL_FLAG_HAS_BASE_COLOR;
            if srgb_base {
                flags |= MATERIAL_FLAG_SRGB_BASE_COLOR;
            }
        }
        if has_norm {
            flags |= MATERIAL_FLAG_HAS_NORMAL;
        }
        if has_mr {
            flags |= MATERIAL_FLAG_HAS_MR;
        }
        if has_emis {
            flags |= MATERIAL_FLAG_HAS_EMISSIVE;
            if srgb_emis {
                flags |= MATERIAL_FLAG_SRGB_EMISSIVE;
            }
        }
        if has_occ {
            flags |= MATERIAL_FLAG_HAS_OCCLUSION;
        }
        if has_env {
            flags |= MATERIAL_FLAG_HAS_ENV;
            if srgb_env {
                flags |= MATERIAL_FLAG_SRGB_ENV;
            }
        }
        if has_lm {
            flags |= MATERIAL_FLAG_HAS_LIGHTMAP;
            if srgb_lm {
                flags |= MATERIAL_FLAG_SRGB_LIGHTMAP;
            }
        }
        // PBR materials share the 56-word toon_parameters block for 52-word IBL/lightmap uniforms.
        if key.parameters[9] == 0 {
            GpuMaterialEntry::with_bindless_pbr(
                key.parameters,
                key.environment_parameters,
                [base_slot, norm_slot, mr_slot, emis_slot],
                occ_slot,
                flags,
                env_slot,
                lm_slot,
            )
        } else {
            GpuMaterialEntry::with_textures(
                key.parameters,
                key.toon_parameters,
                [base_slot, norm_slot, mr_slot, emis_slot],
                occ_slot,
                flags,
            )
        }
    }

    pub(super) fn is_material_bindless_eligible(&self, mat: &MaterialKey) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = mat;
            false
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !self.bindless_textures.is_enabled() || !self.material_table.is_supported() {
                return false;
            }
            // Support full opaque + alpha-mask PBR (parameters[4] == 0 or 1, parameters[9] == 0),
            // including normal/MR/emissive/occlusion maps, IBL, and lightmaps.
            if mat.program.is_some()
                || mat.parameters[4] == 2.0f32.to_bits()
                || mat.parameters[9] != 0
            {
                return false;
            }
            let valid_texture = |tex: TextureKey| -> bool {
                match tex {
                    TextureKey::White => true,
                    TextureKey::External(id) => {
                        self.bindless_textures.slot_for(id.0).is_some()
                            && self.textures.by_id(id).default_sampler
                    }
                    TextureKey::Embedded(mesh_id, idx) => {
                        let asset = self.assets.by_id(mesh_id);
                        asset.embedded_default_sampler.contains(&(idx as usize))
                            && self
                                .bindless_textures
                                .slot_for_key(
                                    crate::bindless_textures::BindlessTextureKey::Embedded(
                                        mesh_id.0, idx,
                                    ),
                                )
                                .is_some()
                    }
                    TextureKey::View(_) => false,
                }
            };
            if !mat.textures.iter().all(|&t| valid_texture(t)) {
                return false;
            }
            if !valid_texture(mat.lightmap_texture) {
                return false;
            }
            if mat.environment_texture != TextureKey::White {
                let Some(env_key) = self.bindless_key_for_environment(mat.environment_texture)
                else {
                    return false;
                };
                if self.bindless_textures.slot_for_key(env_key).is_none() {
                    return false;
                }
            }
            true
        }
    }

    pub(super) fn is_batch_bindless_eligible(&self, batch: &Batch) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = batch;
            false
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if batch.blended
                || batch.has_splatmap
                || matches!(batch.geometry, Geometry::Terrain(..))
            {
                return false;
            }
            if batch.static_instances.is_some() && batch.baked_bindless_slot.is_none() {
                return false;
            }
            self.is_material_bindless_eligible(&batch.material)
        }
    }

    /// Classify the specialized shader permutation for `batch` from its material/geometry state.
    pub(super) fn batch_shader_permutation(batch: &Batch) -> program_shader::ShaderPermutation {
        let mat = &batch.material;
        if mat.program.is_some() {
            return program_shader::ShaderPermutation::Monolithic;
        }
        if matches!(batch.geometry, Geometry::Terrain(..)) || batch.has_splatmap {
            return program_shader::ShaderPermutation::SplatmapTerrain;
        }
        if mat.parameters[9] == 1.0f32.to_bits() {
            return program_shader::ShaderPermutation::Unlit;
        }
        if mat.parameters[9] == 2.0f32.to_bits() {
            return program_shader::ShaderPermutation::Toon;
        }
        let p = &mat.parameters;
        let translucency = (f32::from_bits(p[18]).abs().round() as u32) >> 1;
        let transmission = (f32::from_bits(p[26]).abs().round() as u32) >> 1;
        let ior = (f32::from_bits(p[34]).abs().round() as u32) >> 1;
        let clearcoat = f32::from_bits(p[19]);
        let sheen = f32::from_bits(p[35]);
        let rim = f32::from_bits(p[51]);
        if translucency != 0
            || transmission != 0
            || ior != 0
            || clearcoat > 0.0
            || sheen > 0.0
            || rim > 0.0
        {
            program_shader::ShaderPermutation::PbrAdvanced
        } else {
            program_shader::ShaderPermutation::PbrBasic
        }
    }

    pub(super) fn intern_material_table_entry(
        &mut self,
        key: &MaterialKey,
        used: &FastSet<MaterialKey>,
    ) -> Option<u32> {
        const _: () = assert!(
            crate::material_table::TOON_PARAMETER_WORDS == toon::PARAMETER_COUNT,
            "GpuMaterialEntry toon parameter count must match renderer_toon::PARAMETER_COUNT"
        );
        if !self.bindless_textures.is_enabled() || !self.material_table.is_supported() {
            return None;
        }
        let entry = self.build_gpu_material_entry(key);
        if let Some(slot) = self.material_table.intern(entry) {
            return Some(slot);
        }
        // Table reached 4096 historical entries (e.g. animated uv_scroll): compact down
        // to the currently active view material set (`<= 2048` entries).
        self.material_table.clear();
        for live_key in used {
            let live_entry = self.build_gpu_material_entry(live_key);
            let _ = self.material_table.intern(live_entry);
        }
        self.material_table.lookup(&entry)
    }

    pub(super) fn admit_materials(
        &mut self,
        used: &FastSet<MaterialKey>,
    ) -> Result<(), RenderError> {
        self.admit_materials_inner(used, true)
    }

    pub(super) fn admit_materials_preserving_live(
        &mut self,
        used: &FastSet<MaterialKey>,
    ) -> Result<(), RenderError> {
        self.admit_materials_inner(used, false)
    }

    fn admit_materials_inner(
        &mut self,
        used: &FastSet<MaterialKey>,
        retire_unused: bool,
    ) -> Result<(), RenderError> {
        let max_bindings = self.resource_limits.max_material_bindings as usize;
        if used.len() > max_bindings {
            return Err(error("Draw exceeds 2,048 distinct material bindings"));
        }
        // Warm static views (including repeated secondary views) need neither a
        // retirement scan nor any pool work when every required key is already live.
        if self.materials_all_admitted(used) {
            return Ok(());
        }
        // All views submit before the next view updates buffers. Only absent keys
        // can donate a slot: live materials must never alias mutable uniforms.
        // Leftovers are dropped before returning so historical keys are never retained.
        let mut retired = std::mem::take(&mut self.retired_materials);
        if retire_unused {
            retired.retire_unused(&mut self.materials, used);
        }
        for &key in used {
            if self.materials.contains_key(&key) {
                continue;
            }
            if let Some((old, binding)) = retired.pop(material_cache::Resources::from(&key)) {
                let uploaded = binding.update(&self.queue, &old, &key);
                self.material_binding_reuses = self.material_binding_reuses.saturating_add(1);
                self.material_uniform_upload_bytes =
                    self.material_uniform_upload_bytes.saturating_add(uploaded);
                self.materials.insert(key, binding);
                self.intern_material_table_entry(&key, used);
                continue;
            }
            let maps = std::array::from_fn(|index| {
                let map = self.texture_maps(key.textures[index]);
                // Toon row_index reads the colour map's red byte as an integer, so it
                // needs the undecoded view.
                let row_index =
                    index == 0 && toon::row_index_view(&key.parameters, &key.toon_parameters);
                (
                    if index == 1 || index == 2 || index == 4 || row_index {
                        &map.linear
                    } else {
                        &map.srgb
                    },
                    &map.sampler,
                )
            });
            let mut encoded_params = key.parameters;
            material::encode_texture_skip_mask(
                &mut encoded_params,
                key.textures.map(|t| t != TextureKey::White),
            );
            let values = encoded_params.map(f32::from_bits);
            let program_maps = std::array::from_fn(|index| {
                let map = self.texture_maps(key.program_textures[index]);
                (
                    if key.program_data[index] {
                        &map.linear
                    } else {
                        &map.srgb
                    },
                    &map.sampler,
                )
            });
            let environment_view = match key.environment_texture {
                TextureKey::External(id) => {
                    let asset = self.textures.by_id(id);
                    asset.last_used_frame.set(self.texture_lru_clock);
                    asset
                        .prefiltered_env
                        .as_ref()
                        .map_or(&asset.maps.srgb, |(view, _)| view)
                }
                other => &self.texture_maps(other).srgb,
            };
            let lightmap = self.texture_maps(key.lightmap_texture);
            let binding = material_gpu::bind(
                &self.device,
                &self.material_layout,
                material_gpu::MaterialBindInputs {
                    maps,
                    parameters: material_gpu::Parameters {
                        emissive_normal: values[..4].try_into().unwrap(),
                        alpha: values[4..8].try_into().unwrap(),
                        occlusion: values[8..12].try_into().unwrap(),
                        transforms: std::array::from_fn(|i| {
                            values[12 + i * 8..20 + i * 8].try_into().unwrap()
                        }),
                    },
                    program_maps,
                    program_parameters: std::array::from_fn(|slot| {
                        std::array::from_fn(|channel| {
                            f32::from_bits(key.program_parameters[slot * 4 + channel])
                        })
                    }),
                    toon: material_gpu::ToonBinding {
                        palette: &self.texture_maps(key.toon_palette).srgb,
                        parameters: key.toon_parameters.map(f32::from_bits),
                    },
                    environment: material_gpu::EnvironmentBinding {
                        maps: [
                            (environment_view, &self.environment_sampler),
                            (&lightmap.srgb, &lightmap.sampler),
                        ],
                        parameters: key.environment_parameters.map(f32::from_bits),
                    },
                    brdf_lut: (&self.brdf_lut_view, &self.brdf_lut_sampler),
                },
            );
            self.material_binding_creations = self.material_binding_creations.saturating_add(1);
            self.material_uniform_upload_bytes = self
                .material_uniform_upload_bytes
                .saturating_add(672 + (toon::PARAMETER_COUNT * 4) as u64);
            self.materials.insert(key, binding);
            self.intern_material_table_entry(&key, used);
        }
        retired.clear();
        self.retired_materials = retired;
        Ok(())
    }
    pub(super) fn validate_environment(
        &self,
        entities: &[RenderEntity],
    ) -> Result<(), RenderError> {
        let presence = EntityPresence::scan(entities);
        self.validate_environment_cached(entities, presence, None)
            .map(drop)
    }
    pub(super) fn validate_environment_cached(
        &self,
        entities: &[RenderEntity],
        presence: EntityPresence,
        mut surface_cache: Option<&mut FastMap<usize, ResolvedProgram>>,
    ) -> Result<bool, RenderError> {
        if presence.environment {
            environment::frame(entities).map_err(error)?;
        }
        if presence.outline {
            outline::requirements(entities, false).map_err(error)?;
        }
        if !presence.surface && !presence.toon && !presence.environment {
            return Ok(false);
        }
        let mut any_vertex_program = false;
        for e in entities {
            if e.surface.is_some() && e.gpu_particle_emitter.is_some() {
                return Err(error("Compute particle surface programs are unsupported"));
            }
            let vertex_program = if let Some(surface) = e.surface.as_deref() {
                let resolved = if entity_allows_sprite_domain(e) {
                    self.resolve_sprite_program(surface)?
                } else {
                    self.resolve_program(surface, engine_assets::ProgramDomain::Surface)?
                };
                let has_vertex = resolved.has_vertex;
                any_vertex_program |= has_vertex;
                if let Some(cache) = surface_cache.as_deref_mut() {
                    cache.insert(
                        surface as *const engine_model::SurfaceDefinition as usize,
                        resolved,
                    );
                }
                has_vertex
            } else {
                false
            };
            if e.material_features.as_ref().is_some_and(|f| {
                f.shading == engine_model::MaterialShading::Toon && f.toon.is_none()
            }) {
                return Err(error("Toon shading requires toon settings"));
            }
            if let Some(features) = e.material_features.as_ref()
                && let Some(toon) = &features.toon
            {
                toon.validate().map_err(error)?;
                if let Some(id) = &toon.palette {
                    let texture = self.textures.get(id).ok_or_else(|| {
                        missing_asset_error("Toon palette", id, "is not admitted")
                    })?;
                    toon::validate_palette(texture.size, toon.thresholds.len()).map_err(error)?;
                }
                // A dormant row_index on a PBR or unlit material reads no texture.
                if features.shading == engine_model::MaterialShading::Toon
                    && toon.texture_mode == engine_model::ToonTextureMode::RowIndex
                    && e.color_texture.is_none()
                {
                    return Err(error(
                        "Toon row_index needs a base-color texture whose red byte selects the row",
                    ));
                }
            }
            if vertex_program
                && (e.terrain.is_some()
                    || e.sprite.is_some()
                    || e.tilemap.is_some()
                    || e.sprite_skin.is_some()
                    || e.skin.is_some()
                    || e.morph_weights.is_some()
                    || (e.mesh_id.is_none()
                        && e.instance_set.is_none()
                        && e.instance_burst.is_none()
                        && e.procedural_mesh.is_none()
                        && !["box", "sphere", "capsule", "cylinder", "ring"]
                            .contains(&e.kind.as_str()))
                    || e.mesh_id
                        .as_ref()
                        .and_then(|id| self.assets.get(id))
                        .is_some_and(|asset| {
                            asset.parts.iter().any(|p| !p.morph_targets.is_empty())
                        }))
            {
                return Err(error(
                    "Vertex programs support static meshes and primitives; skinning, morphs, sprites, tiles and terrain require an explicit supported deformation adapter",
                ));
            }

            for texture in [
                e.environment_lighting.as_ref().map(|v| &v.texture),
                e.reflection_probe.as_ref().map(|v| &v.texture),
            ]
            .into_iter()
            .flatten()
            {
                let image = self.textures.get(texture).ok_or_else(|| {
                    missing_asset_error("Environment texture", texture, "is not loaded")
                })?;
                if !image.environment.equirectangular {
                    return Err(error(
                        "Environment images require2:1 dimensions and height at least2",
                    ));
                }
            }
            if let Some(v) = &e.lightmap {
                self.external_texture(Some(&v.texture))?;
            }
        }
        Ok(any_vertex_program)
    }
    pub(super) fn attach_environment_in_place(
        &self,
        key: &mut MaterialKey,
        entity: &RenderEntity,
        selected: Option<environment::Selection<'_>>,
    ) -> Result<(), RenderError> {
        if entity.view_texture.is_none() && selected.is_none() && entity.lightmap.is_none() {
            return Ok(());
        }
        if let Some(binding) = &entity.view_texture {
            let slot = self
                .view_textures
                .iter()
                .position(|(id, _)| id == &binding.view)
                .ok_or_else(|| error("View texture source is not prepared"))?;
            key.textures[0] = TextureKey::View(ViewTextureId(slot as u32));
        }
        let mut values = [0.; 52];
        if let Some(selected) = selected {
            key.environment_texture = self.external_texture(Some(selected.texture))?;
            let asset = self.textures.get(selected.texture).unwrap();
            let image = &asset.environment;
            for i in 0..9 {
                values[i * 4..i * 4 + 4].copy_from_slice(&image.coefficients[i]);
            }
            values[3] = 1.; // Presence is distinct from intensity zero.
            let (max_mip, prefilter_mode) = if let Some((_, ldr_max_mip)) = asset.prefiltered_env {
                (ldr_max_mip, 1.0)
            } else if image.prefiltered_ggx {
                (
                    image.max_mip,
                    if image.rgbm_range > 0.0 { 2.0 } else { 1.0 },
                )
            } else {
                (image.max_mip, 0.0)
            };
            values[36..40].copy_from_slice(&[
                selected.intensity,
                selected.rotation.cos(),
                selected.rotation.sin(),
                max_mip,
            ]);
            values[42] = prefilter_mode;
            values[43] = image.rgbm_range;
        }
        if let Some(map) = &entity.lightmap {
            key.lightmap_texture = self.external_texture(Some(&map.texture))?;
            values[40] = 1.;
            values[41] = map.intensity;
            let t = &map.transform;
            let (cos_r, sin_r) = if t.rotation.to_bits() == 0 {
                (1.0f32, 0.0f32)
            } else {
                let (s, c) = t.rotation.sin_cos();
                (c, s)
            };
            values[44..52].copy_from_slice(&[
                t.offset[0],
                t.offset[1],
                t.scale[0],
                t.scale[1],
                cos_r,
                sin_r,
                t.tex_coord as f32,
                0.,
            ]);
        }
        key.environment_parameters = values.map(f32::to_bits);
        Ok(())
    }
    pub(super) fn attach_environment(
        &self,
        mut key: MaterialKey,
        entity: &RenderEntity,
        selected: Option<environment::Selection<'_>>,
    ) -> Result<MaterialKey, RenderError> {
        self.attach_environment_in_place(&mut key, entity, selected)?;
        Ok(key)
    }
    pub(super) fn attach_surface(
        &self,
        key: MaterialKey,
        surface: Option<&engine_model::SurfaceDefinition>,
    ) -> Result<MaterialKey, RenderError> {
        self.attach_program(key, surface, engine_assets::ProgramDomain::Surface)
    }
    fn resolve_program(
        &self,
        surface: &engine_model::SurfaceDefinition,
        domain: engine_assets::ProgramDomain,
    ) -> Result<ResolvedProgram, RenderError> {
        self.resolve_program_with(surface, |actual| actual == domain)
    }
    fn resolve_sprite_program(
        &self,
        surface: &engine_model::SurfaceDefinition,
    ) -> Result<ResolvedProgram, RenderError> {
        self.resolve_program_with(surface, |actual| {
            matches!(
                actual,
                engine_assets::ProgramDomain::Surface | engine_assets::ProgramDomain::Sprite
            )
        })
    }
    fn resolve_program_with(
        &self,
        surface: &engine_model::SurfaceDefinition,
        accepts: impl FnOnce(engine_assets::ProgramDomain) -> bool,
    ) -> Result<ResolvedProgram, RenderError> {
        surface.validate().map_err(error)?;
        let programs = self.programs.borrow();
        let (program_id, program) =
            programs
                .programs
                .get_with_id(&surface.program)
                .ok_or_else(|| {
                    missing_asset_error("Material program", &surface.program, "is not loaded")
                })?;
        if !accepts(program.source.domain) {
            return Err(error("Shader program domain does not match its binding"));
        }
        let values = program
            .source
            .resolve_parameters_validated(&surface.parameters)
            .map_err(diagnostics_error)?;
        let parameters = std::array::from_fn(|index| values[index / 4][index % 4].to_bits());
        let mut textures = [TextureKey::White; 4];
        let mut data = [false; 4];
        for texture in &program.compiled.texture_bindings {
            let slot = texture.slot as usize;
            textures[slot] = self.external_texture(Some(&texture.asset))?;
            data[slot] = texture.role == engine_assets::ProgramTextureRole::Data;
        }
        Ok(ResolvedProgram {
            id: program_id,
            parameters,
            textures,
            data,
            has_vertex: program.source.vertex.is_some(),
        })
    }
    pub(super) fn validate_program(
        &self,
        surface: &engine_model::SurfaceDefinition,
        domain: engine_assets::ProgramDomain,
    ) -> Result<(), RenderError> {
        self.resolve_program(surface, domain).map(drop)
    }
    pub(super) fn attach_program_in_place(
        &self,
        key: &mut MaterialKey,
        surface: Option<&engine_model::SurfaceDefinition>,
        domain: engine_assets::ProgramDomain,
    ) -> Result<(), RenderError> {
        let Some(surface) = surface else {
            return Ok(());
        };
        let resolved = if domain == engine_assets::ProgramDomain::Surface {
            if let Some(&cached) = self
                .surface_cache
                .get(&(surface as *const engine_model::SurfaceDefinition as usize))
            {
                cached
            } else {
                self.resolve_program(surface, domain)?
            }
        } else {
            self.resolve_program(surface, domain)?
        };
        key.program = Some(resolved.id);
        // A programmable UV mapping requires derivative-based normal-map tangents.
        key.parameters[7] = 0f32.to_bits();
        key.program_parameters = resolved.parameters;
        key.program_textures = resolved.textures;
        key.program_data = resolved.data;
        Ok(())
    }
    pub(super) fn attach_program(
        &self,
        mut key: MaterialKey,
        surface: Option<&engine_model::SurfaceDefinition>,
        domain: engine_assets::ProgramDomain,
    ) -> Result<MaterialKey, RenderError> {
        self.attach_program_in_place(&mut key, surface, domain)?;
        Ok(key)
    }
    pub(super) fn sprite_material(
        &self,
        surface: Option<&engine_model::SurfaceDefinition>,
        normal_texture: Option<&str>,
        emissive_texture: Option<&str>,
        receiver_material: sprites::SpriteReceiverMaterial,
        allow_sprite_domain: bool,
    ) -> Result<MaterialKey, RenderError> {
        let mut textures = [TextureKey::White; 5];
        textures[1] = self.external_texture(normal_texture)?;
        textures[3] = self.external_texture(emissive_texture)?;
        let values = material::Values {
            emissive: receiver_material.emissive.map(f32::from_bits),
            normal_scale: f32::from_bits(receiver_material.normal_strength),
            ..material::Values::default()
        };
        let mut params = values.parameters(false);
        params[10] = receiver_material.specular_intensity;
        params[11] = receiver_material.shininess;
        let mut key = MaterialKey::new(textures, params);
        let Some(surface) = surface else {
            return Ok(key);
        };
        if !allow_sprite_domain {
            return self.attach_surface(key, Some(surface));
        }
        let resolved = if let Some(&cached) = self
            .surface_cache
            .get(&(surface as *const engine_model::SurfaceDefinition as usize))
        {
            cached
        } else {
            self.resolve_sprite_program(surface)?
        };
        key.program = Some(resolved.id);
        key.parameters[7] = 0f32.to_bits();
        key.program_parameters = resolved.parameters;
        key.program_textures = resolved.textures;
        key.program_data = resolved.data;
        Ok(key)
    }
    pub fn sprite_pipeline_cache_stats(&self) -> crate::SpritePipelineCacheStats {
        self.programs.borrow().sprite_pipelines.stats()
    }
    pub fn import_material_program(
        &mut self,
        id: &str,
        bytes: &[u8],
    ) -> Result<Admission, RenderError> {
        if !sha256_matches_hex(bytes, id) {
            return Err(error(
                "Material program ID must match the immutable source SHA256",
            ));
        }
        let source = engine_assets::MaterialProgram::parse(bytes).map_err(diagnostics_error)?;
        let compiled = source.compile().map_err(diagnostics_error)?;
        let mut cache = self.programs.borrow_mut();
        if let Some(program) = cache.programs.get(id) {
            return Ok(platform::ready(Some(program.metadata.clone())));
        }
        if let Some(pending) = cache
            .tickets
            .values()
            .find(|pending| pending.id == id && pending.epoch == cache.epoch)
        {
            #[cfg(target_arch = "wasm32")]
            return Ok(pending
                .promise
                .as_ref()
                .expect("staged promise is installed synchronously")
                .clone());
            #[cfg(not(target_arch = "wasm32"))]
            return Err(error(format!(
                "Material program {} already has pending admission; await its future",
                pending.id
            )));
        }
        if cache.programs.len() + cache.tickets.len() >= program_gpu::MAX_PROGRAMS
            || cache
                .programs
                .values()
                .map(|program| program.bytes)
                .sum::<usize>()
                + cache
                    .tickets
                    .values()
                    .map(|pending| pending.bytes)
                    .sum::<usize>()
                + bytes.len()
                > program_gpu::MAX_PROGRAM_BYTES
        {
            return Err(error(
                "Material program cache exceeds 32 programs or 512 KiB source bytes",
            ));
        }
        cache.generation = cache.generation.wrapping_add(1);
        let generation = cache.generation;
        let epoch = cache.epoch;
        let (cached_sprite, sprite_cache_miss_key) = if source.domain
            == engine_assets::ProgramDomain::Sprite
        {
            let key = crate::sprite_programs::wgsl_cache_key(&compiled.wgsl, self.hdr_supported);
            if let Some(existing) = cache.sprite_pipelines.get(&key).cloned() {
                (Some(existing), None)
            } else {
                cache.sprite_pipelines.record_miss();
                (None, Some(key))
            }
        } else {
            (None, None)
        };
        cache.tickets.insert(
            generation,
            program_gpu::Pending {
                id: id.into(),
                epoch,
                bytes: bytes.len(),
                #[cfg(target_arch = "wasm32")]
                promise: None,
            },
        );
        drop(cache);
        let allocation = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let candidate = program_gpu::prepare(
            &self.device,
            &mut self.shader_cache,
            program_gpu::PrepareRequest {
                source,
                compiled,
                layouts: program_gpu::Layouts {
                    post: &self.post_passes.effects,
                    camera: &self.camera_layout,
                    shadows: &self.shadow_layout,
                    material: &self.material_layout,
                    skin: &self.skin_layout,
                    texture: &self.texture_layout,
                    soft: &self.soft_layout,
                    cache: self.pipeline_cache.as_ref(),
                },
                hdr: self.hdr_supported,
                bytes: bytes.len(),
                asset_id: id,
                cached_sprite,
            },
        );
        let checked = scope.pop();
        let allocated = allocation.pop();
        let state = self.programs.clone();
        let id = id.to_owned();
        let cancelled = state.clone();
        let mut reservation = platform::Reservation::new(move || {
            cancelled.borrow_mut().tickets.remove(&generation);
        });
        let promise = platform::admission(async move {
            let failure = checked.await;
            let allocation_failure = allocated.await;
            let mut cache = state.borrow_mut();
            let owns_ticket = cache.tickets.remove(&generation).is_some();
            reservation.disarm();
            if let Some(failure) = failure.or(allocation_failure) {
                return Err(error(format!(
                    "Material program failed real mesh/shadow/sprite GPU validation: {failure}"
                )));
            }
            if cache.epoch != epoch || !owns_ticket {
                return Err(error("Material program admission was superseded"));
            }
            if let Some(cache_key) = sprite_cache_miss_key
                && let Some(sprite_pipelines) = &candidate.sprite
            {
                cache
                    .sprite_pipelines
                    .insert(cache_key, sprite_pipelines.clone());
            }
            let result = Some(candidate.metadata.clone());
            cache.programs.insert(id, candidate);
            Ok(result)
        });
        #[cfg(target_arch = "wasm32")]
        {
            self.programs
                .borrow_mut()
                .tickets
                .get_mut(&generation)
                .expect("reserved admission exists")
                .promise = Some(promise.clone());
        }
        Ok(promise)
    }
    fn program_ids(&self, entities: &[RenderEntity]) -> BTreeSet<String> {
        let mut ids: BTreeSet<_> = entities
            .iter()
            .filter_map(|e| e.surface.as_ref())
            .map(|s| s.program.clone())
            .collect();
        for config in entities.iter().filter_map(|e| e.render_pipeline.as_ref()) {
            ids.extend(config.post.effects.iter().map(|s| s.program.clone()));
        }
        // Manual preview configuration also owns its immutable effect dependencies.
        ids.extend(
            self.render_cache
                .borrow()
                .manual
                .post
                .effects
                .iter()
                .map(|s| s.program.clone()),
        );
        ids
    }
    pub fn missing_material_programs(&self, entities: &[RenderEntity]) -> String {
        let cache = self.programs.borrow();
        let missing: BTreeSet<_> = self
            .program_ids(entities)
            .into_iter()
            .filter(|id| !cache.programs.contains_key(id))
            .collect();
        serde_json::json!(missing).to_string()
    }
    /// Count one emitted toon-shaded draw (entity, GLB part, instance-set or burst part)
    /// whose authored row plus `row_offset` lies past its atlas. Dormant toon settings on
    /// PBR or unlit materials draw no ramp and are not counted.
    pub(super) fn count_toon_row_clamp(&self, e: &RenderEntity, material_name: Option<&str>) {
        let Some(features) = e.material_features.as_ref() else {
            return;
        };
        if features.shading != engine_model::MaterialShading::Toon {
            return;
        }
        if let Some(toon) = &features.toon
            && let Some(texture) = toon.palette.as_ref().and_then(|id| self.textures.get(id))
            && toon::row_clamped(toon, material_name, texture.size[1])
        {
            self.toon_row_clamped.set(self.toon_row_clamped.get() + 1);
        }
    }
    /// `authored_material` writing into a caller-owned reusable `MaterialKey` without
    /// zeroing unused optional parameter blocks (`program_parameters`, `environment_parameters`,
    /// `toon_parameters`) on every entity when they are already clean.
    pub(super) fn authored_part_material_into(
        &self,
        e: &RenderEntity,
        material_name: Option<&str>,
        out: &mut MaterialKey,
        dirty_blocks: &mut u8,
    ) -> Result<material::Values, RenderError> {
        const DIRTY_PROGRAM: u8 = 1;
        const DIRTY_ENV: u8 = 2;
        const DIRTY_TOON: u8 = 4;
        if (*dirty_blocks & DIRTY_PROGRAM) != 0 {
            out.program = None;
            out.program_parameters = [0; 64];
            out.program_textures = [TextureKey::White; 4];
            out.program_data = [false; 4];
        }
        if (*dirty_blocks & DIRTY_ENV) != 0 {
            out.environment_texture = TextureKey::White;
            out.lightmap_texture = TextureKey::White;
            out.environment_parameters = [0; 52];
        }
        if (*dirty_blocks & DIRTY_TOON) != 0 {
            out.toon_parameters = [0; toon::PARAMETER_COUNT];
            out.toon_palette = TextureKey::White;
        }
        *dirty_blocks = 0;

        if e.material_features.is_none()
            && e.color_texture.is_none()
            && e.surface.is_none()
            && e.terrain.is_none()
        {
            out.textures = [TextureKey::White; 5];
            out.parameters = material::DEFAULT_PARAMETERS;
            return Ok(material::Values::default());
        }
        let features = e.material_features.as_deref();
        let values = features
            .map(|f| material::Values::authored_at(f, self.presentation_time))
            .unwrap_or_default();
        out.textures = [
            self.external_texture(e.color_texture.as_deref())?,
            self.external_texture(features.and_then(|f| f.normal_texture.as_deref()))?,
            self.external_texture(features.and_then(|f| f.metallic_roughness_texture.as_deref()))?,
            self.external_texture(features.and_then(|f| f.emissive_texture.as_deref()))?,
            self.external_texture(features.and_then(|f| f.occlusion_texture.as_deref()))?,
        ];
        out.parameters = values.parameters(out.textures[1] != TextureKey::White);
        if e.surface.is_some() {
            self.attach_program_in_place(
                out,
                e.surface.as_deref(),
                engine_assets::ProgramDomain::Surface,
            )?;
            *dirty_blocks |= DIRTY_PROGRAM;
        }
        self.outline_frame.apply(e, &mut out.parameters);
        if let Some(toon) = features.and_then(|f| f.toon.as_ref()) {
            out.toon_parameters = toon::part_parameters(Some(toon), material_name);
            out.toon_palette = self.external_texture(toon.palette.as_deref())?;
            *dirty_blocks |= DIRTY_TOON;
        }
        if let Some(t) = &e.terrain
            && t.layers.iter().any(|l| l.texture.is_some())
        {
            if e.surface.is_some() {
                return Err(error(
                    "Textured terrain owns its fragment texture slots; attach custom surface programs to separate geometry",
                ));
            }
            for (i, layer) in t.layers.iter().enumerate() {
                let texture = layer.texture.as_ref();
                out.program_textures[i] =
                    self.external_texture(texture.map(|t| t.asset.as_str()))?;
                let scale = texture.map_or(1., |t| t.meters_per_repeat.recip());
                let triplanar = texture
                    .is_some_and(|t| t.projection == engine_model::TerrainProjection::Triplanar);
                for (j, v) in [scale, if triplanar { 1. } else { 0. }, 0., 0.]
                    .into_iter()
                    .enumerate()
                {
                    out.program_parameters[i * 4 + j] = v.to_bits();
                }
                for (j, v) in layer.color.into_iter().enumerate() {
                    out.program_parameters[(i + 4) * 4 + j] = v.to_bits();
                }
            }
            out.program_parameters[32] = 1f32.to_bits();
            *dirty_blocks |= DIRTY_PROGRAM;
        }
        Ok(values)
    }
    /// `authored_material` for a GLB primitive whose material is named `material_name`:
    /// a toon material's `parts` row replaces its `row` for that primitive.
    pub(super) fn authored_part_material(
        &self,
        e: &RenderEntity,
        material_name: Option<&str>,
    ) -> Result<(material::Values, MaterialKey), RenderError> {
        if e.material_features.is_none()
            && e.color_texture.is_none()
            && e.surface.is_none()
            && e.terrain.is_none()
        {
            return Ok((material::Values::default(), MaterialKey::DEFAULT));
        }
        let mut key = MaterialKey::DEFAULT;
        let mut dirty = 0u8;
        let values = self.authored_part_material_into(e, material_name, &mut key, &mut dirty)?;
        Ok((values, key))
    }
    pub(super) fn prepare_terrain(
        &mut self,
        entities: &[RenderEntity],
    ) -> Result<BTreeSet<String>, RenderError> {
        let sources = terrain::sources(entities, &mut self.terrain_hashes).map_err(error)?;
        // Prepare every CPU candidate before touching GPU/cache state. Preserve the
        // last admitted scene plus at most one bounded speculative candidate.
        let mut pending = Vec::new();
        for (key, source) in &sources {
            if !self.terrain_meshes.contains_key(key) {
                let meshes = (0..=source.lod_distances.len())
                    .map(|tier| source.transition_mesh(tier))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(error)?;
                pending.push((
                    key.clone(),
                    meshes,
                    source.layers.iter().any(|layer| layer.texture.is_some()),
                ));
            }
        }
        self.terrain_meshes
            .retain(|key, _| self.terrain_active.contains(key) || sources.contains_key(key));
        for (key, meshes, textured) in pending {
            let meshes = meshes
                .into_iter()
                .map(|source| {
                    let vertices = source
                        .vertices
                        .into_iter()
                        .map(|v| Vertex {
                            position: v.position,
                            normal: v.normal,
                            uv: v.uv,
                            joints: v.weights.map(|w| (w * 65535.).round() as u16),
                            color: DEFAULT_VERTEX_COLOR,
                            weights: if textured {
                                [1.; 4]
                            } else {
                                [v.color[0], v.color[1], v.color[2], 1.]
                            },
                            tangent: [
                                v.target_normal[0],
                                v.target_normal[1],
                                v.target_normal[2],
                                v.target_height - v.position[1],
                            ],
                            uv1: [v.roughness, v.metallic],
                        })
                        .collect();
                    mesh(&self.device, vertices, source.indices, [1.; 3], 1., 1.)
                })
                .collect();
            self.terrain_meshes.insert(key, meshes);
            self.geometry_generation = self.geometry_generation.wrapping_add(1);
        }
        Ok(sources.into_keys().collect())
    }
    pub(super) fn terrain_geometry(&self, entity: &RenderEntity) -> Result<Geometry, String> {
        let source = entity.terrain.as_ref().ok_or("Missing terrain source")?;
        let distance = self
            .raster_observer_camera()
            .eye()
            .distance(entity_matrix(entity).transform_point3(Vec3::ZERO));
        let id = self
            .terrain_hashes
            .get(source)
            .and_then(|hash| self.terrain_meshes.get_id(hash))
            .ok_or("Terrain mesh is not prepared")?;
        Ok(Geometry::Terrain(id, source.tier(distance)))
    }
}

fn entity_allows_sprite_domain(e: &RenderEntity) -> bool {
    (e.sprite.is_some() || e.tilemap.is_some())
        && e.mesh_id.is_none()
        && e.terrain.is_none()
        && e.instance_set.is_none()
        && e.instance_burst.is_none()
        && e.procedural_mesh.is_none()
        && e.decal.is_none()
        && !["box", "sphere", "capsule", "cylinder", "ring"].contains(&e.kind.as_str())
}
