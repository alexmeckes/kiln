//! GPU morph target blending: immutable per-mesh `Rgba32Float` delta textures and
//! compact dynamic-offset per-actor weight uniforms shared on Group 3 alongside skinning.
//!
//! Works on BOTH WebGPU and WebGL2 (`--features webgl`, GLSL ES 300):
//! - Uses a vertex-stage non-filterable `texture_2d<f32>` (`textureLoad` / `texelFetch`),
//!   avoiding vertex-stage storage buffers and adding ZERO fragment texture units.
//! - Delta textures are uploaded ONCE when a mesh loads; animating morph weights uploads
//!   only 144 bytes per changed actor into a shared dynamic-offset uniform buffer.
use bytemuck::{Pod, Zeroable};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(target_arch = "wasm32", feature = "native"))]
use wgpu::util::DeviceExt;

pub const MAX_MORPH_TARGETS: usize = engine_assets::MAX_MORPH_TARGETS;
pub const MORPH_WEIGHT_VECS: usize = MAX_MORPH_TARGETS / 4;
pub const MORPH_UNIFORM_BYTES: usize = std::mem::size_of::<GpuMorphUniforms>();
#[cfg(any(target_arch = "wasm32", feature = "native"))]
const MORPH_UNIFORM_WORDS: usize = MORPH_UNIFORM_BYTES / std::mem::size_of::<u32>();

static NEXT_MORPH_TABLE_ID: AtomicU64 = AtomicU64::new(1);

/// Compact per-actor morph weights and atlas metadata bound at `@group(3) @binding(1)`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuMorphUniforms {
    /// Up to 32 morph target weights packed as 8 `vec4<f32>`.
    pub weights: [[f32; 4]; MORPH_WEIGHT_VECS],
    /// `[target_count, vertex_count, atlas_width, texels_per_delta]`.
    /// `target_count == 0` disables morph deformation in the vertex shader.
    pub meta: [u32; 4],
}

const _: () = assert!(std::mem::size_of::<GpuMorphUniforms>() == 144);

#[cfg(any(target_arch = "wasm32", feature = "native"))]
#[inline]
fn uniform_bits(uniforms: &GpuMorphUniforms) -> [u32; MORPH_UNIFORM_WORDS] {
    let mut bits = [0u32; MORPH_UNIFORM_WORDS];
    for (i, v) in uniforms.weights.iter().enumerate() {
        bits[i * 4] = v[0].to_bits();
        bits[i * 4 + 1] = v[1].to_bits();
        bits[i * 4 + 2] = v[2].to_bits();
        bits[i * 4 + 3] = v[3].to_bits();
    }
    bits[32] = uniforms.meta[0];
    bits[33] = uniforms.meta[1];
    bits[34] = uniforms.meta[2];
    bits[35] = uniforms.meta[3];
    bits
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
#[inline]
fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + align - 1) & !(align - 1)
}

/// Identifies a mesh part's immutable morph delta texture and dynamic weight slot for a draw call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GpuMorphBinding {
    pub table_id: u64,
    pub slot: u32,
}

/// CPU-packed RGBA32F morph delta atlas ready for one-time GPU texture upload.
#[derive(Clone, Debug)]
pub struct PackedMorphAtlas {
    pub vertex_count: u32,
    pub target_count: u32,
    pub width: u32,
    pub height: u32,
    pub texels_per_delta: u32,
    pub texels: Vec<[f32; 4]>,
}

/// Immutable per-mesh-primitive GPU morph delta texture uploaded ONCE on mesh import.
pub struct GpuMorphTable {
    id: u64,
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    vertex_count: u32,
    target_count: u32,
    atlas_width: u32,
    atlas_height: u32,
    texels_per_delta: u32,
    gpu_bytes: usize,
}

impl GpuMorphTable {
    /// Pack per-vertex morph target position, normal, and optional tangent deltas into a
    /// WebGL2/WebGPU-compatible 2D `Rgba32Float` texel grid within `max_dimension`.
    pub fn pack_texels(
        vertex_count: usize,
        targets: &[engine_assets::MorphTarget],
        max_dimension: u32,
    ) -> Result<PackedMorphAtlas, String> {
        if vertex_count == 0 {
            return Err("GPU morph table requires at least one vertex".into());
        }
        if targets.is_empty() || targets.len() > MAX_MORPH_TARGETS {
            return Err(format!(
                "GPU morph table requires 1..={MAX_MORPH_TARGETS} targets, got {}",
                targets.len()
            ));
        }
        if max_dimension == 0 {
            return Err("GPU morph table max_dimension must be >= 1".into());
        }
        let mut has_tangent_deltas = false;
        for target in targets {
            let normals_ok = target.normals.is_empty() || target.normals.len() == vertex_count;
            let tangents_ok = target.tangents.is_empty() || target.tangents.len() == vertex_count;
            if target.positions.len() != vertex_count || !normals_ok || !tangents_ok {
                return Err(
                    "Morph target delta arrays must match the primitive vertex count".into(),
                );
            }
            for &p in &target.positions {
                if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
                    return Err("Morph target position delta must be finite".into());
                }
            }
            for &n in &target.normals {
                if !n[0].is_finite() || !n[1].is_finite() || !n[2].is_finite() {
                    return Err("Morph target normal delta must be finite".into());
                }
            }
            for &t in &target.tangents {
                if !t[0].is_finite() || !t[1].is_finite() || !t[2].is_finite() {
                    return Err("Morph target tangent delta must be finite".into());
                }
                if t[0] != 0.0 || t[1] != 0.0 || t[2] != 0.0 {
                    has_tangent_deltas = true;
                }
            }
        }

        let target_count = targets.len();
        let texels_per_delta = if has_tangent_deltas { 3usize } else { 2usize };
        let total_texels = vertex_count
            .checked_mul(target_count)
            .and_then(|v| v.checked_mul(texels_per_delta))
            .ok_or_else(|| "GPU morph delta atlas texel count overflow".to_owned())?;

        let max_dim = max_dimension as usize;
        let preferred_width = max_dim.clamp(1, 2048);
        let width = if total_texels <= preferred_width {
            total_texels.max(1)
        } else if total_texels.div_ceil(preferred_width) <= max_dim {
            preferred_width
        } else {
            max_dim
        };
        let height = total_texels.div_ceil(width);
        if width > max_dim || height > max_dim {
            return Err(format!(
                "GPU morph delta atlas ({width}x{height}) exceeds adapter max_texture_dimension_2d ({max_dim})"
            ));
        }

        let mut texels = vec![[0.0f32; 4]; width * height];
        for v in 0..vertex_count {
            for (t, target) in targets.iter().enumerate() {
                let base = (v * target_count + t) * texels_per_delta;
                let p = target.positions[v];
                let n = target.normals.get(v).copied().unwrap_or([0.0; 3]);
                texels[base] = [p[0], p[1], p[2], 0.0];
                texels[base + 1] = [n[0], n[1], n[2], 0.0];
                if has_tangent_deltas {
                    let tan = target.tangents.get(v).copied().unwrap_or([0.0; 3]);
                    texels[base + 2] = [tan[0], tan[1], tan[2], 0.0];
                }
            }
        }

        Ok(PackedMorphAtlas {
            vertex_count: vertex_count as u32,
            target_count: target_count as u32,
            width: width as u32,
            height: height as u32,
            texels_per_delta: texels_per_delta as u32,
            texels,
        })
    }

    /// Estimate GPU bytes needed for a primitive's morph delta texture without uploading.
    pub fn estimate_gpu_bytes(
        vertex_count: usize,
        targets: &[engine_assets::MorphTarget],
        max_dimension: u32,
    ) -> usize {
        if vertex_count == 0 || targets.is_empty() || targets.len() > MAX_MORPH_TARGETS {
            return 0;
        }
        let has_tangents = targets.iter().any(|t| {
            t.tangents
                .iter()
                .any(|d| d[0] != 0.0 || d[1] != 0.0 || d[2] != 0.0)
        });
        let stride = if has_tangents { 3 } else { 2 };
        let Some(total_texels) = vertex_count
            .checked_mul(targets.len())
            .and_then(|v| v.checked_mul(stride))
        else {
            return 0;
        };
        let max_dim = (max_dimension as usize).max(1);
        let preferred_width = max_dim.clamp(1, 2048);
        let width = if total_texels <= preferred_width {
            total_texels.max(1)
        } else if total_texels.div_ceil(preferred_width) <= max_dim {
            preferred_width
        } else {
            max_dim
        };
        let height = total_texels.div_ceil(width);
        width
            .saturating_mul(height)
            .saturating_mul(std::mem::size_of::<[f32; 4]>())
    }

    /// Upload immutable morph target deltas ONCE into a GPU `Rgba32Float` 2D texture.
    pub fn from_targets(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertex_count: usize,
        targets: &[engine_assets::MorphTarget],
        max_dimension: u32,
    ) -> Result<Self, String> {
        let packed = Self::pack_texels(vertex_count, targets, max_dimension)?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Immutable GPU morph target delta atlas"),
            size: wgpu::Extent3d {
                width: packed.width,
                height: packed.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&packed.texels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(packed.width * 16),
                rows_per_image: Some(packed.height),
            },
            wgpu::Extent3d {
                width: packed.width,
                height: packed.height,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let gpu_bytes = packed.texels.len() * std::mem::size_of::<[f32; 4]>();
        let id = NEXT_MORPH_TABLE_ID.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            id,
            _texture: texture,
            view,
            vertex_count: packed.vertex_count,
            target_count: packed.target_count,
            atlas_width: packed.width,
            atlas_height: packed.height,
            texels_per_delta: packed.texels_per_delta,
            gpu_bytes,
        })
    }

    #[inline]
    pub fn id(&self) -> u64 {
        self.id
    }

    #[inline]
    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    #[inline]
    pub fn vertex_count(&self) -> u32 {
        self.vertex_count
    }

    #[inline]
    pub fn target_count(&self) -> u32 {
        self.target_count
    }

    #[inline]
    pub fn atlas_width(&self) -> u32 {
        self.atlas_width
    }

    #[inline]
    pub fn atlas_height(&self) -> u32 {
        self.atlas_height
    }

    #[inline]
    pub fn texels_per_delta(&self) -> u32 {
        self.texels_per_delta
    }

    #[inline]
    pub fn gpu_bytes(&self) -> usize {
        self.gpu_bytes
    }

    /// Pack per-actor morph weights into `GpuMorphUniforms` bound alongside this table.
    pub fn build_uniforms(&self, weights: &[f32]) -> Result<GpuMorphUniforms, String> {
        if weights.len() != self.target_count as usize
            || weights.iter().any(|w| !w.is_finite() || w.abs() > 8.0)
        {
            return Err(
                "Presented morph weight count must match the selected primitive targets; weights are finite [-8,8]"
                    .into(),
            );
        }
        let mut packed = [[0.0f32; 4]; MORPH_WEIGHT_VECS];
        for (i, &w) in weights.iter().enumerate() {
            packed[i >> 2][i & 3] = w;
        }
        Ok(GpuMorphUniforms {
            weights: packed,
            meta: [
                self.target_count,
                self.vertex_count,
                self.atlas_width,
                self.texels_per_delta,
            ],
        })
    }
}

/// Summary returned by [`GpuMorphPool::flush`].
#[cfg(any(target_arch = "wasm32", feature = "native"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MorphFlushResult {
    pub(crate) bytes_uploaded: u64,
    pub(crate) data_changed: bool,
    pub(crate) bind_groups_rebuilt: bool,
}

/// Shared dynamic-offset GPU morph weight uniform pool and Group 3 bind-group manager
/// combining `@binding(0)` skin palette + `@binding(1)` morph weights + `@binding(2)` morph delta atlas.
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(crate) struct GpuMorphPool {
    alignment: usize,
    weights_buffer: wgpu::Buffer,
    weights_buffer_size: usize,
    _dummy_texture: wgpu::Texture,
    dummy_view: wgpu::TextureView,
    default_bind_group: wgpu::BindGroup,
    table_bind_groups: HashMap<u64, wgpu::BindGroup>,
    bound_skin_buffer_generation: u64,
    slot_uniforms: Vec<GpuMorphUniforms>,
    slot_dedup: HashMap<(u64, [u32; MORPH_UNIFORM_WORDS]), u32>,
    uploaded_bits: Vec<[u32; MORPH_UNIFORM_WORDS]>,
    active_slots: u32,
    last_draws: usize,
    last_upload_bytes: u64,
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
impl GpuMorphPool {
    /// Group 3 bind-group layout entries shared by color, shadow, outline, OIT, and custom surface pipelines.
    pub(crate) fn group3_layout_entries(
        skin_min_binding_size: u64,
    ) -> [wgpu::BindGroupLayoutEntry; 3] {
        [
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(skin_min_binding_size),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(MORPH_UNIFORM_BYTES as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ]
    }

    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        skin_buffer: &wgpu::Buffer,
        skin_buffer_generation: u64,
        skin_binding_size: u64,
    ) -> Self {
        let alignment = (device.limits().min_uniform_buffer_offset_alignment as usize)
            .max(MORPH_UNIFORM_BYTES)
            .next_power_of_two();
        // Start with 16 slots (slot 0 = disabled/identity + 15 active morph slots).
        let initial_slots = 16usize;
        let weights_buffer_size = align_up(initial_slots * alignment, alignment);
        let initial_bytes = vec![0u8; weights_buffer_size];
        let weights_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Shared dynamic-offset GPU morph weights"),
            contents: &initial_bytes,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let dummy_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Placeholder 1x1 GPU morph delta texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let zero_texel = [0.0f32; 4];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &dummy_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&zero_texel),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(16),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let dummy_view = dummy_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let default_bind_group = Self::create_group3_bind_group(
            device,
            layout,
            skin_buffer,
            skin_binding_size,
            &weights_buffer,
            &dummy_view,
            "Default Group 3 skin+morph binding",
        );

        let identity = GpuMorphUniforms {
            weights: [[0.0; 4]; MORPH_WEIGHT_VECS],
            meta: [0, 0, 1, 2],
        };
        let identity_bits = uniform_bits(&identity);
        Self {
            alignment,
            weights_buffer,
            weights_buffer_size,
            _dummy_texture: dummy_texture,
            dummy_view,
            default_bind_group,
            table_bind_groups: HashMap::new(),
            bound_skin_buffer_generation: skin_buffer_generation,
            slot_uniforms: vec![identity],
            slot_dedup: HashMap::new(),
            uploaded_bits: vec![identity_bits],
            active_slots: 0,
            last_draws: 0,
            last_upload_bytes: 0,
        }
    }

    fn create_group3_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        skin_buffer: &wgpu::Buffer,
        skin_binding_size: u64,
        weights_buffer: &wgpu::Buffer,
        delta_view: &wgpu::TextureView,
        label: &str,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: skin_buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(skin_binding_size),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: weights_buffer,
                        offset: 0,
                        size: wgpu::BufferSize::new(MORPH_UNIFORM_BYTES as u64),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(delta_view),
                },
            ],
        })
    }

    pub(crate) fn begin_view(&mut self) {
        self.active_slots = 0;
        self.last_draws = 0;
        self.last_upload_bytes = 0;
        self.slot_dedup.clear();
    }

    /// Stage per-actor morph weights into a dynamic-offset uniform slot for the current view.
    /// Identical `(table_id, weights)` tuples share a slot within the same view so identical
    /// morphed instances can batch cleanly.
    pub(crate) fn acquire_slot(
        &mut self,
        table: &GpuMorphTable,
        weights: &[f32],
    ) -> Result<GpuMorphBinding, String> {
        let uniforms = table.build_uniforms(weights)?;
        let bits = uniform_bits(&uniforms);
        let key = (table.id(), bits);
        self.last_draws += 1;
        if let Some(&slot) = self.slot_dedup.get(&key) {
            return Ok(GpuMorphBinding {
                table_id: table.id(),
                slot,
            });
        }
        self.active_slots += 1;
        let slot = self.active_slots;
        let idx = slot as usize;
        if idx < self.slot_uniforms.len() {
            self.slot_uniforms[idx] = uniforms;
        } else {
            self.slot_uniforms.push(uniforms);
        }
        self.slot_dedup.insert(key, slot);
        Ok(GpuMorphBinding {
            table_id: table.id(),
            slot,
        })
    }

    /// Returns `true` if flushing this view will write new bytes to `weights_buffer`
    /// or reallocate the buffer (used to flush open multi-view command encoders first).
    pub(crate) fn has_pending_writes(&self) -> bool {
        let required_size = (self.active_slots as usize + 1) * self.alignment;
        if required_size > self.weights_buffer_size {
            return true;
        }
        for slot in 1..=self.active_slots as usize {
            let bits = uniform_bits(&self.slot_uniforms[slot]);
            if self.uploaded_bits.get(slot).copied() != Some(bits) {
                return true;
            }
        }
        false
    }

    /// Upload changed morph weight uniform slots and refresh Group 3 bind groups if either
    /// the skin palette buffer or morph weights buffer reallocated.
    pub(crate) fn flush(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        skin_buffer: &wgpu::Buffer,
        skin_buffer_generation: u64,
        skin_binding_size: u64,
    ) -> MorphFlushResult {
        let required_size = align_up(
            (self.active_slots as usize + 1) * self.alignment,
            self.alignment,
        );
        let mut weights_resized = false;
        if required_size > self.weights_buffer_size {
            let new_size = required_size.next_power_of_two();
            self.weights_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Shared dynamic-offset GPU morph weights"),
                size: new_size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.weights_buffer_size = new_size;
            self.uploaded_bits.clear();
            let identity = self.slot_uniforms[0];
            queue.write_buffer(&self.weights_buffer, 0, bytemuck::bytes_of(&identity));
            self.uploaded_bits.push(uniform_bits(&identity));
            weights_resized = true;
        }

        let bind_groups_rebuilt =
            weights_resized || self.bound_skin_buffer_generation != skin_buffer_generation;
        if bind_groups_rebuilt {
            self.default_bind_group = Self::create_group3_bind_group(
                device,
                layout,
                skin_buffer,
                skin_binding_size,
                &self.weights_buffer,
                &self.dummy_view,
                "Default Group 3 skin+morph binding",
            );
            self.table_bind_groups.clear();
            self.bound_skin_buffer_generation = skin_buffer_generation;
        }

        let mut bytes_uploaded = 0u64;
        let mut data_changed = false;
        for slot in 1..=self.active_slots as usize {
            let uniforms = self.slot_uniforms[slot];
            let bits = uniform_bits(&uniforms);
            let needs_upload = self.uploaded_bits.get(slot).copied() != Some(bits);
            if needs_upload {
                let offset = (slot * self.alignment) as u64;
                let data = bytemuck::bytes_of(&uniforms);
                queue.write_buffer(&self.weights_buffer, offset, data);
                bytes_uploaded += data.len() as u64;
                data_changed = true;
                if slot < self.uploaded_bits.len() {
                    self.uploaded_bits[slot] = bits;
                } else {
                    self.uploaded_bits
                        .resize(slot + 1, [0; MORPH_UNIFORM_WORDS]);
                    self.uploaded_bits[slot] = bits;
                }
            }
        }
        self.last_upload_bytes = bytes_uploaded;
        MorphFlushResult {
            bytes_uploaded,
            data_changed,
            bind_groups_rebuilt,
        }
    }

    pub(crate) fn ensure_table_bind_group(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        skin_buffer: &wgpu::Buffer,
        skin_binding_size: u64,
        table: &GpuMorphTable,
    ) {
        let id = table.id();
        self.table_bind_groups.entry(id).or_insert_with(|| {
            Self::create_group3_bind_group(
                device,
                layout,
                skin_buffer,
                skin_binding_size,
                &self.weights_buffer,
                table.view(),
                "Per-mesh Group 3 skin+morph binding",
            )
        });
    }

    #[inline]
    pub(crate) fn bind_group(&self, table_id: Option<u64>) -> &wgpu::BindGroup {
        match table_id {
            Some(id) => self
                .table_bind_groups
                .get(&id)
                .unwrap_or(&self.default_bind_group),
            None => &self.default_bind_group,
        }
    }

    #[inline]
    pub(crate) fn dynamic_offset(&self, slot: u32) -> u32 {
        slot * self.alignment as u32
    }

    pub(crate) fn clear_tables(&mut self) {
        self.table_bind_groups.clear();
    }

    #[inline]
    pub(crate) fn last_draws(&self) -> usize {
        self.last_draws
    }

    #[inline]
    pub(crate) fn last_upload_bytes(&self) -> u64 {
        self.last_upload_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_morph_pack_texels_wraps_within_webgl2_dimension_limit() {
        let vertex_count = 1_500usize;
        let targets = vec![
            engine_assets::MorphTarget {
                positions: (0..vertex_count)
                    .map(|v| [v as f32 * 0.01, 0.5, -0.25])
                    .collect(),
                normals: vec![[0.0, 0.1, 0.0]; vertex_count],
                tangents: vec![[0.0; 3]; vertex_count],
            },
            engine_assets::MorphTarget {
                positions: (0..vertex_count)
                    .map(|v| [-0.25, v as f32 * 0.005, 1.0])
                    .collect(),
                normals: vec![[0.2, 0.0, -0.1]; vertex_count],
                tangents: vec![[0.0; 3]; vertex_count],
            },
        ];
        // 1500 verts * 2 targets * 2 texels = 6000 texels -> wraps into 2048 x 3
        let packed = GpuMorphTable::pack_texels(vertex_count, &targets, 2048).unwrap();
        assert_eq!(packed.vertex_count, 1500);
        assert_eq!(packed.target_count, 2);
        assert_eq!(packed.texels_per_delta, 2);
        assert_eq!(packed.width, 2048);
        assert_eq!(packed.height, 3);
        assert_eq!(packed.texels.len(), 2048 * 3);

        // Verify exact texel indexing for vertex 1234, target 1:
        let base = (1234 * 2 + 1) * 2;
        assert_eq!(packed.texels[base], [-0.25, 1234.0 * 0.005, 1.0, 0.0]);
        assert_eq!(packed.texels[base + 1], [0.2, 0.0, -0.1, 0.0]);
    }

    #[test]
    fn gpu_morph_pack_texels_uses_stride_3_when_tangents_are_nonzero() {
        let targets = vec![engine_assets::MorphTarget {
            positions: vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
            normals: vec![[0.1, 0.2, 0.3], [0.4, 0.5, 0.6]],
            tangents: vec![[0.0, 0.0, 0.0], [0.7, 0.8, 0.9]],
        }];
        let packed = GpuMorphTable::pack_texels(2, &targets, 2048).unwrap();
        assert_eq!(packed.texels_per_delta, 3);
        assert_eq!(packed.width, 6);
        assert_eq!(packed.height, 1);
        assert_eq!(packed.texels[3], [4.0, 5.0, 6.0, 0.0]);
        assert_eq!(packed.texels[4], [0.4, 0.5, 0.6, 0.0]);
        assert_eq!(packed.texels[5], [0.7, 0.8, 0.9, 0.0]);
    }

    #[test]
    fn gpu_morph_pack_rejects_nonfinite_and_invalid_counts() {
        let bad_nan = vec![engine_assets::MorphTarget {
            positions: vec![[f32::NAN, 0.0, 0.0]],
            normals: vec![[0.0; 3]],
            tangents: vec![[0.0; 3]],
        }];
        assert!(GpuMorphTable::pack_texels(1, &bad_nan, 2048).is_err());
        assert!(GpuMorphTable::pack_texels(0, &bad_nan, 2048).is_err());
        assert!(GpuMorphTable::pack_texels(1, &[], 2048).is_err());
    }

    #[test]
    fn arena_gpu_morph_wgsl_translates_cleanly_to_webgl2_glsl_es_300() {
        let default_prog = engine_assets::default_surface_program_wgsl();
        let source = format!(
            "{}\n{}\n{}",
            include_str!("arena.wgsl").replace(
                "// ENGINE_MATERIAL_PROGRAM",
                &format!(
                    "{default_prog}\n\
@group(2) @binding(12) var _engine_program_texture_0: texture_2d<f32>;\n\
@group(2) @binding(13) var _engine_program_sampler_0: sampler;\n\
@group(2) @binding(14) var _engine_program_texture_1: texture_2d<f32>;\n\
@group(2) @binding(15) var _engine_program_sampler_1: sampler;\n\
@group(2) @binding(16) var _engine_program_texture_2: texture_2d<f32>;\n\
@group(2) @binding(17) var _engine_program_sampler_2: sampler;\n\
@group(2) @binding(18) var _engine_program_texture_3: texture_2d<f32>;\n\
@group(2) @binding(19) var _engine_program_sampler_3: sampler;\n\
fn _engine_finite(value:f32, fallback:f32, low:f32, high:f32)->f32 {{ return select(fallback,clamp(value,low,high),value==value && abs(value)<=1e20); }}\n\
fn _engine_radiance_channel(value:f32)->f32 {{ return select(0.,clamp(value,0.,65504.),value==value); }}\n\
fn _engine_radiance(value:vec3<f32>)->vec3<f32> {{ return vec3<f32>(_engine_radiance_channel(value.r),_engine_radiance_channel(value.g),_engine_radiance_channel(value.b)); }}\n\
fn _engine_material(input:MaterialInput)->MaterialOutput {{ return material_default(input); }}\n\
{}",
                    include_str!("oit-output.wgsl")
                )
            ),
            include_str!("toon.wgsl"),
            include_str!("outline_prepass.wgsl")
        );
        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("arena.wgsl with GPU morph must validate cleanly");

        for entry_name in [
            "_engine_vertex_main",
            "_engine_vertex_shadow",
            "_engine_vertex_shadow_depth",
        ] {
            let mut out = String::new();
            let options = naga::back::glsl::Options {
                version: naga::back::glsl::Version::Embedded {
                    version: 300,
                    is_webgl: true,
                },
                writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
                binding_map: Default::default(),
                zero_initialize_workgroup_memory: true,
            };
            let pipeline = naga::back::glsl::PipelineOptions {
                shader_stage: naga::ShaderStage::Vertex,
                entry_point: entry_name.to_owned(),
                multiview: None,
            };
            let mut writer = naga::back::glsl::Writer::new(
                &mut out,
                &module,
                &info,
                &options,
                &pipeline,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .expect("GLSL ES 300 writer init for arena GPU morph");
            writer
                .write()
                .expect("GLSL ES 300 translation for arena GPU morph");
            assert!(out.contains("#version 300 es"), "{entry_name}");
            assert!(
                out.contains("texelFetch"),
                "expected vertex texelFetch for GPU morph in {entry_name}"
            );
            assert!(
                out.contains("gl_VertexID"),
                "expected gl_VertexID for GPU morph in {entry_name}"
            );
            // ANGLE in WKWebView counts both built-ins against the 16 vertex inputs.
            let attributes = out
                .lines()
                .filter(|line| line.starts_with("layout(location = ") && line.contains(") in "))
                .count();
            let built_ins = ["gl_VertexID", "gl_InstanceID"]
                .iter()
                .filter(|name| out.contains(**name))
                .count();
            assert!(
                attributes >= 9,
                "found {attributes} attributes in {entry_name}"
            );
            assert!(
                attributes + built_ins <= 16,
                "{entry_name} uses {attributes} attributes and {built_ins} built-ins; WebGL2 allows 16"
            );
        }
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "native"))]
    mod gpu_tests {
        use crate::SceneRenderer;
        use engine_assets::moldpack::{
            PackAsset, PackBone, PackMaterial, PackMesh, PackMorphTarget, PackSkin, PackSubMesh,
        };
        use engine_core::{MorphWeights, RenderEntity, RenderSkin};
        use glam::{Mat4, Vec3};
        use serde_json::Value;

        struct MorphTestGeometry {
            positions: Vec<[f32; 3]>,
            normals: Vec<[f32; 3]>,
            uvs: Vec<[f32; 2]>,
            tangents: Vec<[f32; 4]>,
            indices: Vec<u32>,
            joints: Vec<[u16; 4]>,
            weights: Vec<[f32; 4]>,
            morphs: Vec<PackMorphTarget>,
        }

        fn build_morph_test_geometry() -> MorphTestGeometry {
            let rings = 6usize;
            let segments = 8usize;
            let height = 2.0f32;
            let radius = 0.55f32;
            let mut positions = Vec::with_capacity(rings * segments);
            let mut normals = Vec::with_capacity(rings * segments);
            let mut uvs = Vec::with_capacity(rings * segments);
            let mut tangents = Vec::with_capacity(rings * segments);
            let mut joints = Vec::with_capacity(rings * segments);
            let mut weights = Vec::with_capacity(rings * segments);
            let mut delta_pos_0 = Vec::with_capacity(rings * segments);
            let mut delta_nrm_0 = Vec::with_capacity(rings * segments);
            let mut delta_pos_1 = Vec::with_capacity(rings * segments);
            let mut delta_nrm_1 = Vec::with_capacity(rings * segments);
            for r in 0..rings {
                let t = r as f32 / (rings - 1) as f32;
                let y = t * height;
                for s in 0..segments {
                    let angle = s as f32 * (std::f32::consts::TAU / segments as f32);
                    let (sin_a, cos_a) = (angle.sin(), angle.cos());
                    positions.push([cos_a * radius, y, sin_a * radius]);
                    normals.push([cos_a, 0.0, sin_a]);
                    uvs.push([s as f32 / segments as f32, t]);
                    tangents.push([-sin_a, 0.0, cos_a, 1.0]);
                    joints.push([0, 1, 0, 0]);
                    weights.push([1.0 - t, t, 0.0, 0.0]);
                    // Target 0: radial puff + upward stretch.
                    delta_pos_0.push([cos_a * 0.45 * t, 0.35 * t, sin_a * 0.45 * t]);
                    delta_nrm_0.push([cos_a * 0.2, 0.25 * t, sin_a * 0.2]);
                    // Target 1: lateral shear in +X.
                    delta_pos_1.push([0.7 * t, -0.15 * t, 0.2 * t]);
                    delta_nrm_1.push([0.15, 0.1 * t, 0.0]);
                }
            }
            let mut indices = Vec::with_capacity((rings - 1) * segments * 6);
            for r in 0..(rings - 1) {
                let row0 = (r * segments) as u32;
                let row1 = ((r + 1) * segments) as u32;
                for s in 0..segments {
                    let next = ((s + 1) % segments) as u32;
                    let s = s as u32;
                    indices.extend_from_slice(&[
                        row0 + s,
                        row1 + s,
                        row1 + next,
                        row0 + s,
                        row1 + next,
                        row0 + next,
                    ]);
                }
            }
            let morphs = vec![
                PackMorphTarget {
                    name: "inflate".into(),
                    position_deltas: delta_pos_0,
                    normal_deltas: delta_nrm_0,
                },
                PackMorphTarget {
                    name: "shear".into(),
                    position_deltas: delta_pos_1,
                    normal_deltas: delta_nrm_1,
                },
            ];
            MorphTestGeometry {
                positions,
                normals,
                uvs,
                tangents,
                indices,
                joints,
                weights,
                morphs,
            }
        }

        fn make_pack_asset(
            name: &str,
            geom: &MorphTestGeometry,
            positions: Vec<[f32; 3]>,
            normals: Vec<[f32; 3]>,
            morph_targets: Vec<PackMorphTarget>,
        ) -> PackAsset {
            let icount = geom.indices.len() as u32;
            let bones = vec![
                PackBone {
                    index: 0,
                    name: "root".into(),
                    parent: None,
                    rest_translation: [0.0, 0.0, 0.0],
                    rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    inverse_bind_matrix: Mat4::IDENTITY.to_cols_array(),
                },
                PackBone {
                    index: 1,
                    name: "top".into(),
                    parent: Some(0),
                    rest_translation: [0.0, 2.0, 0.0],
                    rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    inverse_bind_matrix: Mat4::from_translation(Vec3::new(0.0, -2.0, 0.0))
                        .to_cols_array(),
                },
            ];
            PackAsset {
                name: name.into(),
                textures: Vec::new(),
                materials: vec![PackMaterial {
                    name: Some("mat".into()),
                    base_color: [0.82, 0.42, 0.24, 1.0],
                    roughness: 0.55,
                    metallic: 0.05,
                    double_sided: true,
                    ..PackMaterial::default()
                }],
                lods: vec![PackMesh {
                    name: format!("{name}_lod0"),
                    lod_level: 0,
                    positions,
                    normals,
                    uvs: geom.uvs.clone(),
                    tangents: geom.tangents.clone(),
                    colors: Vec::new(),
                    indices: geom.indices.clone(),
                    submeshes: vec![PackSubMesh {
                        material_index: 0,
                        material_slot: 0,
                        index_offset: 0,
                        index_count: icount,
                    }],
                    bounds: ([-2.0, -0.5, -2.0], [2.0, 3.0, 2.0]),
                    max_distance_error: 0.0,
                    max_normal_error_deg: 0.0,
                }],
                colliders: Vec::new(),
                skin: Some(PackSkin {
                    bones,
                    joints: geom.joints.clone(),
                    weights: geom.weights.clone(),
                    morph_targets,
                    clips: Vec::new(),
                    ragdoll_capsules: Vec::new(),
                    sockets: Vec::new(),
                }),
            }
        }

        fn make_actor(
            id: &str,
            mesh_hash: &str,
            bend_rad: f32,
            morph_weights: Option<Vec<f32>>,
        ) -> RenderEntity {
            let root = Mat4::IDENTITY;
            let top =
                Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)) * Mat4::from_rotation_z(bend_rad);
            let mut entity: RenderEntity = serde_json::from_str(&format!(
                r#"{{"id":"{id}","label":"{id}","kind":"mesh","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"actor","active":true}}"#
            ))
            .unwrap();
            entity.mesh_id = Some(mesh_hash.into());
            entity.mesh_node = Some(0);
            entity.skin = Some(Box::new(RenderSkin {
                skin_index: 0,
                joint_world_matrices: vec![root.to_cols_array_2d(), top.to_cols_array_2d()],
            }));
            entity.morph_weights = morph_weights.map(|weights| Box::new(MorphWeights { weights }));
            entity
        }

        fn cpu_pre_deform(
            positions: &[[f32; 3]],
            normals: &[[f32; 3]],
            morphs: &[PackMorphTarget],
            weights: &[f32],
        ) -> (Vec<[f32; 3]>, Vec<[f32; 3]>) {
            let mut out_p = positions.to_vec();
            let mut out_n = normals.to_vec();
            for i in 0..positions.len() {
                let mut p = Vec3::from_array(positions[i]);
                let mut n = Vec3::from_array(normals[i]);
                for (mt, &w) in morphs.iter().zip(weights) {
                    p += Vec3::from_array(mt.position_deltas[i]) * w;
                    n += Vec3::from_array(mt.normal_deltas[i]) * w;
                }
                out_p[i] = p.to_array();
                out_n[i] = n.normalize().to_array();
            }
            (out_p, out_n)
        }

        #[test]
        fn gpu_morph_rendering_matches_cpu_reference_with_zero_vertex_uploads() {
            let geom = build_morph_test_geometry();

            let mut gpu_renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
            let mut cpu_ref_renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([64, 64])).unwrap();
            let cam = r#"{"projection":"perspective","target":[0.2,1.1,0],"yaw":0.25,"pitch":0.2,"distance":5.2,"ortho_height":4,"fov_y":0.75,"near":0.1,"far":40}"#;
            let env = r#"{"shadows":true,"fog_density":0.0}"#;
            gpu_renderer.set_camera(cam).unwrap();
            gpu_renderer.set_environment(env).unwrap();
            cpu_ref_renderer.set_camera(cam).unwrap();
            cpu_ref_renderer.set_environment(env).unwrap();

            let gpu_hash = format!("{:064x}", 0xA210_0001_u64);
            let gpu_asset = make_pack_asset(
                "gpu_morph_actor",
                &geom,
                geom.positions.clone(),
                geom.normals.clone(),
                geom.morphs.clone(),
            );
            gpu_renderer
                .import_moldpack_asset(&gpu_hash, &gpu_asset, 0, &[])
                .unwrap();

            let caps_init: Value = serde_json::from_str(&gpu_renderer.capabilities_json()).unwrap();
            assert_eq!(caps_init["morphs"]["gpu"], true);
            assert_eq!(caps_init["morphs"]["gpu_morph_textures"], 1);
            assert!(
                caps_init["morphs"]["gpu_morph_bytes"].as_u64().unwrap() > 0,
                "expected non-zero GPU morph delta texture bytes"
            );

            // Animate weights AND skin pose across multiple frames; verify ZERO CPU vertex buffer uploads
            // and tight pixel parity against a CPU-pre-deformed reference mesh!
            let frames: [(f32, [f32; 2], u64); 3] = [
                (0.0, [0.85, 0.2], 0xA210_1001),
                (0.35, [0.25, 0.9], 0xA210_1002),
                (-0.25, [0.6, -0.45], 0xA210_1003),
            ];
            let mut prev_sha = String::new();
            for (frame_idx, &(bend, morph_w, ref_id)) in frames.iter().enumerate() {
                let gpu_entities = [make_actor(
                    "morph-hero",
                    &gpu_hash,
                    bend,
                    Some(morph_w.to_vec()),
                )];
                if frame_idx == 0 {
                    pollster::block_on(
                        gpu_renderer
                            .prepare_scene_render_pipeline(&gpu_entities)
                            .unwrap(),
                    )
                    .unwrap();
                }
                gpu_renderer.draw_entities(&gpu_entities, &[]).unwrap();
                let gpu_capture = gpu_renderer.capture_rgba().unwrap();
                let caps: Value = serde_json::from_str(&gpu_renderer.capabilities_json()).unwrap();
                assert_eq!(
                    caps["morphs"]["last_uploads"], 0,
                    "frame {frame_idx}: GPU morph path must perform ZERO CPU vertex buffer uploads"
                );
                assert_eq!(
                    caps["morphs"]["last_upload_bytes"], 0,
                    "frame {frame_idx}: GPU morph path must upload ZERO CPU vertex bytes"
                );
                assert_eq!(caps["morphs"]["gpu_morph_draws"], 1);
                assert_eq!(caps["morphs"]["gpu_weight_upload_bytes"], 144);
                let sha = gpu_capture.pixel_sha256();
                assert_ne!(
                    sha, prev_sha,
                    "frame {frame_idx}: animating morph weights must change rendered pixels"
                );
                prev_sha = sha;

                // Repeat identical frame -> 0 weight upload bytes too!
                gpu_renderer.draw_entities(&gpu_entities, &[]).unwrap();
                let caps_repeat: Value =
                    serde_json::from_str(&gpu_renderer.capabilities_json()).unwrap();
                assert_eq!(caps_repeat["morphs"]["last_uploads"], 0);
                assert_eq!(caps_repeat["morphs"]["gpu_weight_upload_bytes"], 0);

                // Build exact CPU-pre-deformed reference mesh (with 0 morph targets) and compare pixels!
                let (ref_pos, ref_nrm) =
                    cpu_pre_deform(&geom.positions, &geom.normals, &geom.morphs, &morph_w);
                let ref_hash = format!("{ref_id:064x}");
                let ref_asset =
                    make_pack_asset("cpu_ref_actor", &geom, ref_pos, ref_nrm, Vec::new());
                cpu_ref_renderer
                    .import_moldpack_asset(&ref_hash, &ref_asset, 0, &[])
                    .unwrap();
                let ref_entities = [make_actor("morph-hero", &ref_hash, bend, None)];
                if frame_idx == 0 {
                    pollster::block_on(
                        cpu_ref_renderer
                            .prepare_scene_render_pipeline(&ref_entities)
                            .unwrap(),
                    )
                    .unwrap();
                }
                cpu_ref_renderer.draw_entities(&ref_entities, &[]).unwrap();
                let ref_capture = cpu_ref_renderer.capture_rgba().unwrap();

                assert_eq!(gpu_capture.rgba.len(), ref_capture.rgba.len());
                let mut max_diff = 0u8;
                let mut sum_diff = 0u64;
                for (&a, &b) in gpu_capture.rgba.iter().zip(&ref_capture.rgba) {
                    let d = a.abs_diff(b);
                    max_diff = max_diff.max(d);
                    sum_diff += u64::from(d);
                }
                let mean_diff = sum_diff as f64 / gpu_capture.rgba.len() as f64;
                assert!(
                    max_diff <= 2 && mean_diff < 0.1,
                    "frame {frame_idx}: GPU morph diverged from CPU reference (max_diff={max_diff}, mean_diff={mean_diff:.4})"
                );
            }

            // With every weight at zero the morph source is skinned like any other mesh.
            let ref_hash = format!("{:064x}", 0xA210_1004_u64);
            let ref_asset = make_pack_asset(
                "cpu_ref_actor",
                &geom,
                geom.positions.clone(),
                geom.normals.clone(),
                Vec::new(),
            );
            cpu_ref_renderer
                .import_moldpack_asset(&ref_hash, &ref_asset, 0, &[])
                .unwrap();
            let morph_source = [make_actor("morph-hero", &gpu_hash, 0.35, Some(vec![0.; 2]))];
            let plain = [make_actor("morph-hero", &ref_hash, 0.35, None)];
            gpu_renderer.draw_entities(&morph_source, &[]).unwrap();
            cpu_ref_renderer.draw_entities(&plain, &[]).unwrap();
            let max_diff = gpu_renderer
                .capture_rgba()
                .unwrap()
                .rgba
                .iter()
                .zip(&cpu_ref_renderer.capture_rgba().unwrap().rgba)
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(
                max_diff <= Some(2),
                "unmorphed source diverged from a plain mesh: {max_diff:?}"
            );
        }
    }
}
