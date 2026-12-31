//! Internal draw, batch, geometry, material-key, and per-view scratch container types.
use super::interner::Handle;
use super::*;

pub(super) const DEFAULT_VERTEX_COLOR: [u16; 4] = [u16::MAX; 4];

#[inline]
pub(super) fn pack_vertex_color(rgba: [f32; 4]) -> [u16; 4] {
    rgba.map(|c| {
        if c.is_finite() {
            (c.clamp(0.0, 1.0) * f32::from(u16::MAX)).round() as u16
        } else {
            u16::MAX
        }
    })
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Vertex {
    pub(super) position: [f32; 3],
    pub(super) normal: [f32; 3],
    pub(super) uv: [f32; 2],
    pub(super) uv1: [f32; 2],
    /// Packed with `color` as one `Uint32x4` attribute (`@location(12)`) so
    /// total vertex attributes stay at 15 (preserving ANGLE WebGL2's 16th slot).
    pub(super) joints: [u16; 4],
    pub(super) color: [u16; 4],
    pub(super) weights: [f32; 4],
    pub(super) tangent: [f32; 4],
}

const _: () = assert!(
    cfg!(target_endian = "little")
        && std::mem::size_of::<Vertex>() == 88
        && std::mem::size_of::<Vertex>() == crate::gpu_skinning::SKIN_VERTEX_STRIDE
        && std::mem::size_of::<Vertex>()
            == std::mem::size_of::<crate::gpu_skinning::GpuSkinVertex>()
        && std::mem::offset_of!(Vertex, position)
            == std::mem::offset_of!(crate::gpu_skinning::GpuSkinVertex, position)
        && std::mem::offset_of!(Vertex, normal)
            == std::mem::offset_of!(crate::gpu_skinning::GpuSkinVertex, normal)
        && std::mem::offset_of!(Vertex, uv)
            == std::mem::offset_of!(crate::gpu_skinning::GpuSkinVertex, uv)
        && std::mem::offset_of!(Vertex, uv1)
            == std::mem::offset_of!(crate::gpu_skinning::GpuSkinVertex, uv1)
        && std::mem::offset_of!(Vertex, joints)
            == std::mem::offset_of!(crate::gpu_skinning::GpuSkinVertex, joints)
        && std::mem::offset_of!(Vertex, color)
            == std::mem::offset_of!(crate::gpu_skinning::GpuSkinVertex, color)
        && std::mem::offset_of!(Vertex, weights)
            == std::mem::offset_of!(crate::gpu_skinning::GpuSkinVertex, weights)
        && std::mem::offset_of!(Vertex, tangent)
            == std::mem::offset_of!(crate::gpu_skinning::GpuSkinVertex, tangent)
);

/// Compact 40-byte vertex stream for static (non-skinned, non-morphed) meshes.
/// Preserves full `f32x2` UV0 precision while encoding unit normal/tangent with 16-bit
/// signed octahedral coordinates (`Snorm16x4`), UV1 with IEEE-754 `Float16x2`, and
/// vertex color with `Unorm8x4` — cutting static vertex memory and VS bandwidth by 2.2x.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct StaticVertex {
    pub(super) position: [f32; 3],
    pub(super) uv: [f32; 2],
    pub(super) oct_nrm_tan: [i16; 4],
    pub(super) uv1: [u16; 2],
    pub(super) color: [u8; 4],
    pub(super) tangent_sign: f32,
}

const _: () = assert!(
    cfg!(target_endian = "little")
        && std::mem::size_of::<StaticVertex>() == 40
        && std::mem::size_of::<StaticVertex>() == crate::mega_buffer::DEFAULT_VERTEX_STRIDE
        && std::mem::offset_of!(StaticVertex, position) == 0
        && std::mem::offset_of!(StaticVertex, uv) == 12
        && std::mem::offset_of!(StaticVertex, oct_nrm_tan) == 20
        && std::mem::offset_of!(StaticVertex, uv1) == 28
        && std::mem::offset_of!(StaticVertex, color) == 32
        && std::mem::offset_of!(StaticVertex, tangent_sign) == 36
);

#[inline]
pub(super) fn encode_oct_snorm16(v: [f32; 3]) -> [i16; 2] {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if !len_sq.is_finite() || len_sq <= 1e-24 {
        return [0, 0];
    }
    let inv_len = 1.0 / len_sq.sqrt();
    let x = v[0] * inv_len;
    let y = v[1] * inv_len;
    let z = v[2] * inv_len;
    let l1 = x.abs() + y.abs() + z.abs();
    let mut ox = x / l1;
    let mut oy = y / l1;
    if z < 0.0 {
        let sx = if ox >= 0.0 { 1.0 } else { -1.0 };
        let sy = if oy >= 0.0 { 1.0 } else { -1.0 };
        let nx = (1.0 - oy.abs()) * sx;
        let ny = (1.0 - ox.abs()) * sy;
        ox = nx;
        oy = ny;
    }
    [
        (ox.clamp(-1.0, 1.0) * 32767.0).round() as i16,
        (oy.clamp(-1.0, 1.0) * 32767.0).round() as i16,
    ]
}

impl StaticVertex {
    #[inline]
    pub(super) fn from_vertex(v: &Vertex) -> Self {
        let oct_n = encode_oct_snorm16(v.normal);
        let tan_len_sq =
            v.tangent[0] * v.tangent[0] + v.tangent[1] * v.tangent[1] + v.tangent[2] * v.tangent[2];
        let (oct_t, tangent_sign) = if tan_len_sq.is_finite() && tan_len_sq > 1e-24 {
            (
                encode_oct_snorm16([v.tangent[0], v.tangent[1], v.tangent[2]]),
                if v.tangent[3] < 0.0 { -1.0 } else { 1.0 },
            )
        } else {
            ([0, 0], 0.0)
        };
        Self {
            position: v.position,
            uv: v.uv,
            oct_nrm_tan: [oct_n[0], oct_n[1], oct_t[0], oct_t[1]],
            uv1: [
                crate::vat::f32_to_f16_bits(v.uv1[0]),
                crate::vat::f32_to_f16_bits(v.uv1[1]),
            ],
            color: v
                .color
                .map(|c| ((u32::from(c) * 255 + 32767) / 65535) as u8),
            tangent_sign,
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct Instance {
    /// Row-major 3x4 affine model matrix (implicit bottom row `[0, 0, 0, 1]`).
    /// Storing 3 rows instead of 4x4 + precomputed 3x4 normal matrix cuts GPU instance
    /// bandwidth by 33% (`144B -> 96B`) and frees 3 vertex attribute slots; the vertex
    /// shader derives the exact 3x3 cofactor inverse-transpose normal matrix in ~6 ALU ops.
    pub(super) model_rows: [[f32; 4]; 3],
    /// Per-instance metadata: `[lod_fade, no_shadows, bindless_or_palette_row, 0.0]`.
    pub(super) meta: [f32; 4],
    pub(super) color: [f32; 4],
    pub(super) material: [f32; 4],
}
const _: () = assert!(std::mem::size_of::<Instance>() == 96);
impl Instance {
    #[inline]
    pub(super) fn with_model(model: Mat4, color: [f32; 3], roughness: f32, metallic: f32) -> Self {
        let x = model.x_axis;
        let y = model.y_axis;
        let z = model.z_axis;
        let w = model.w_axis;
        let negative_det = x.truncate().dot(y.truncate().cross(z.truncate())) < 0.0;
        Self {
            model_rows: [
                [x.x, y.x, z.x, w.x],
                [x.y, y.y, z.y, w.y],
                [x.z, y.z, z.z, w.z],
            ],
            meta: [0.0; 4],
            color: [color[0], color[1], color[2], 1.0],
            material: [roughness, metallic, 0., if negative_det { 2. } else { 0. }],
        }
    }

    #[inline]
    pub(crate) fn model_mat4(&self) -> Mat4 {
        let [r0, r1, r2] = self.model_rows;
        Mat4::from_cols_array_2d(&[
            [r0[0], r1[0], r2[0], 0.0],
            [r0[1], r1[1], r2[1], 0.0],
            [r0[2], r1[2], r2[2], 0.0],
            [r0[3], r1[3], r2[3], 1.0],
        ])
    }

    #[inline]
    pub(super) fn translation(&self) -> Vec3 {
        Vec3::new(
            self.model_rows[0][3],
            self.model_rows[1][3],
            self.model_rows[2][3],
        )
    }

    /// Reference 3x3 cofactor inverse-transpose matching `_engine_cofactor_normal_matrix` in `arena.wgsl`.
    #[cfg(test)]
    pub(super) fn normal_matrix(&self) -> [[f32; 3]; 3] {
        let [r0, r1, r2] = self.model_rows;
        let c0 = Vec3::new(r0[0], r1[0], r2[0]);
        let c1 = Vec3::new(r0[1], r1[1], r2[1]);
        let c2 = Vec3::new(r0[2], r1[2], r2[2]);
        let n0 = c1.cross(c2);
        let n1 = c2.cross(c0);
        let n2 = c0.cross(c1);
        let det = c0.dot(n0);
        let inv_det = if det == 0.0 { 0.0 } else { 1.0 / det };
        [
            (n0 * inv_det).to_array(),
            (n1 * inv_det).to_array(),
            (n2 * inv_det).to_array(),
        ]
    }
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Uniforms {
    pub(super) view_projection: [[f32; 4]; 4],
    pub(super) light_projection: [[f32; 4]; 4],
    pub(super) eye: [f32; 4],
    pub(super) light_direction: [f32; 4],
    pub(super) light_color: [f32; 4],
    pub(super) ambient_exposure: [f32; 4],
    pub(super) fog_color_density: [f32; 4],
    pub(super) settings: [f32; 4],
    pub(super) lights_info: [f32; 4],
    pub(super) lights: [lighting::LightUniform; lighting::MAX_LIGHTS],
    pub(super) local_projections: [[[f32; 4]; 4]; local_shadows::MAX_FACES],
    pub(super) sky_zenith: [f32; 4],
    pub(super) sky_horizon: [f32; 4],
    pub(super) sky_ground: [f32; 4],
    pub(super) light_projection_far: [[f32; 4]; 4],
    /// `(cascades, cascade_blend, atlas_texel_u, atlas_texel_v)`
    pub(super) shadow_cascade: [f32; 4],
    /// `(hemisphere_ambient, specular_aa, contact_shadow, edge_glow)`
    pub(super) env_fx: [f32; 4],
    /// `(time_sec, strength, dir_x, dir_z)` for GPU `COLOR_0` foliage wind-sway.
    pub(super) wind_params: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct LineVertex {
    pub(super) position: [f32; 3],
    pub(super) color: [f32; 3],
}
pub(super) struct Mesh {
    pub(super) vertices: Option<wgpu::Buffer>,
    pub(super) indices: Option<wgpu::Buffer>,
    pub(super) mega_alloc: Option<crate::mega_buffer::MegaMeshAllocation>,
    /// True when the GPU vertex buffer (mega-buffer or per-mesh) stores compact 40B `StaticVertex`.
    pub(super) compact_vertices: bool,
    pub(super) count: u32,
    /// Compact 12B/vertex CPU positions for static (non-skinned, non-morphed) meshes,
    /// used by ray picking and decal clipping (7.3x smaller than retaining 88B `Vertex`).
    pub(super) cpu_positions: Vec<[f32; 3]>,
    /// Full 88B/vertex CPU geometry retained ONLY for skinned or morphed meshes
    /// (empty for static meshes).
    pub(super) cpu_vertices: Vec<Vertex>,
    pub(super) morph_targets: Vec<engine_assets::MorphTarget>,
    pub(super) morph_weights: Vec<f32>,
    pub(super) gpu_morph: Option<crate::morph_gpu::GpuMorphTable>,
    pub(super) node: Option<usize>,
    pub(super) source_world: Mat4,
    pub(super) local_bounds: (Vec3, Vec3),
    pub(super) triangles: Vec<u32>,
    pub(super) color: [f32; 3],
    pub(super) roughness: f32,
    pub(super) metallic: f32,
    pub(super) color_texture: Option<usize>,
    pub(super) normal_texture: Option<usize>,
    pub(super) metallic_roughness_texture: Option<usize>,
    pub(super) emissive_texture: Option<usize>,
    pub(super) occlusion_texture: Option<usize>,
    pub(super) features: material::Values,
    /// glTF material name, the key of a toon material's `parts` mapping.
    pub(super) material_name: Option<String>,
    pub(super) has_uv: bool,
    pub(super) has_uv1: bool,
}
impl Mesh {
    #[inline]
    pub(super) fn vertex_count(&self) -> usize {
        if !self.cpu_vertices.is_empty() {
            self.cpu_vertices.len()
        } else {
            self.cpu_positions.len()
        }
    }

    #[inline]
    pub(super) fn position(&self, index: usize) -> [f32; 3] {
        if !self.cpu_vertices.is_empty() {
            self.cpu_vertices[index].position
        } else {
            self.cpu_positions[index]
        }
    }

    #[cfg(test)]
    #[inline]
    pub(super) fn cpu_vertex_bytes(&self) -> usize {
        self.cpu_vertices.len() * std::mem::size_of::<Vertex>()
            + self.cpu_positions.len() * std::mem::size_of::<[f32; 3]>()
    }
}
pub(super) struct Asset {
    pub(super) nodes: Vec<engine_assets::AssetNode>,
    pub(super) skins: Vec<engine_assets::AssetSkin>,
    pub(super) parts: Vec<Mesh>,
    pub(super) min: Vec3,
    pub(super) max: Vec3,
    pub(super) bytes: usize,
    pub(super) resident_bytes: usize,
    pub(super) textures: BTreeMap<usize, GpuTexture>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) embedded_default_sampler: BTreeSet<usize>,
    pub(super) texture_bytes: usize,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Geometry {
    Cube,
    Sphere,
    Curved(CurvedKind),
    Asset(MeshId, usize),
    Morphed(MeshId, usize, u32),
    Terrain(TerrainId, usize),
    Procedural(ProceduralId),
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum TextureKey {
    White,
    External(TextureId),
    Embedded(MeshId, u32),
    View(ViewTextureId),
}
pub(super) struct GpuTexture {
    pub(super) srgb: wgpu::TextureView,
    pub(super) linear: wgpu::TextureView,
    pub(super) sampler: wgpu::Sampler,
}
#[derive(Clone, Copy, Eq, PartialOrd, Ord)]
pub(crate) struct MaterialKey {
    pub(super) textures: [TextureKey; 5],
    pub(super) parameters: [u32; 52],
    pub(super) program: Option<ProgramId>,
    pub(super) program_parameters: [u32; 64],
    pub(super) program_textures: [TextureKey; 4],
    pub(super) program_data: [bool; 4],
    pub(super) environment_texture: TextureKey,
    pub(super) lightmap_texture: TextureKey,
    pub(super) environment_parameters: [u32; 52],
    pub(super) toon_parameters: [u32; toon::PARAMETER_COUNT],
    pub(super) toon_palette: TextureKey,
}
impl PartialEq for MaterialKey {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        if self.program != other.program
            || self.textures != other.textures
            || self.environment_texture != other.environment_texture
            || self.lightmap_texture != other.lightmap_texture
            || self.toon_palette != other.toon_palette
            || self.parameters != other.parameters
            || self.program_textures != other.program_textures
            || self.program_data != other.program_data
        {
            return false;
        }
        let has_prog = self.program.is_some()
            || self.program_parameters[32] != 0
            || other.program_parameters[32] != 0;
        if has_prog && self.program_parameters != other.program_parameters {
            return false;
        }
        if (self.environment_texture != TextureKey::White
            || self.lightmap_texture != TextureKey::White)
            && self.environment_parameters != other.environment_parameters
        {
            return false;
        }
        if (self.parameters[toon::SHADING_LANE] == 2f32.to_bits()
            || self.toon_palette != TextureKey::White)
            && self.toon_parameters != other.toon_parameters
        {
            return false;
        }
        true
    }
}
impl std::hash::Hash for MaterialKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.textures.hash(state);
        state.write(bytemuck::cast_slice(&self.parameters));
        self.program.hash(state);
        if self.program.is_some() || self.program_parameters[32] != 0 {
            state.write(bytemuck::cast_slice(&self.program_parameters));
        }
        self.program_textures.hash(state);
        self.program_data.hash(state);
        self.environment_texture.hash(state);
        self.lightmap_texture.hash(state);
        if self.environment_texture != TextureKey::White
            || self.lightmap_texture != TextureKey::White
        {
            state.write(bytemuck::cast_slice(&self.environment_parameters));
        }
        self.toon_palette.hash(state);
        if self.parameters[toon::SHADING_LANE] == 2f32.to_bits()
            || self.toon_palette != TextureKey::White
        {
            state.write(bytemuck::cast_slice(&self.toon_parameters));
        }
    }
}
#[derive(Clone, Copy)]
pub(super) struct ResolvedProgram {
    pub(super) id: ProgramId,
    pub(super) parameters: [u32; 64],
    pub(super) textures: [TextureKey; 4],
    pub(super) data: [bool; 4],
    pub(super) has_vertex: bool,
}
impl MaterialKey {
    pub(super) const DEFAULT: Self =
        Self::new([TextureKey::White; 5], material::DEFAULT_PARAMETERS);

    pub(super) const fn new(textures: [TextureKey; 5], parameters: [u32; 52]) -> Self {
        Self {
            textures,
            parameters,
            program: None,
            program_parameters: [0; 64],
            program_textures: [TextureKey::White; 4],
            program_data: [false; 4],
            environment_texture: TextureKey::White,
            lightmap_texture: TextureKey::White,
            environment_parameters: [0; 52],
            toon_parameters: [0; toon::PARAMETER_COUNT],
            toon_palette: TextureKey::White,
        }
    }

    #[inline]
    pub(super) fn references_texture(&self, handle: TextureId) -> bool {
        let target = TextureKey::External(handle);
        self.textures.contains(&target)
            || self.program_textures.contains(&target)
            || self.environment_texture == target
            || self.lightmap_texture == target
            || self.toon_palette == target
    }

    #[inline]
    pub(super) fn references_mesh(&self, mesh_id: MeshId) -> bool {
        let matches = |key: TextureKey| matches!(key, TextureKey::Embedded(id, _) if id == mesh_id);
        self.textures.iter().copied().any(matches)
            || self.program_textures.iter().copied().any(matches)
            || matches(self.environment_texture)
            || matches(self.lightmap_texture)
            || matches(self.toon_palette)
    }
}
/// Deferred CPU source for lazy 2:1 LDR equirectangular IBL prefiltering on adapters
/// lacking GPU compute IBL support (e.g. WebGL2) or wasm32 SH analysis.
pub(super) enum LazyLdrEnvSource {
    Rgba {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    Ktx2 {
        format: engine_assets::moldpack::CompressedTextureFormat,
        mip0: engine_assets::moldpack::Ktx2MipLevel,
    },
}

pub(super) struct TextureAsset {
    pub(super) size: [u32; 2],
    pub(super) maps: GpuTexture,
    /// GGX-prefiltered roughness mip view + `max_mip` for LDR 2:1 equirectangular textures
    /// (populated strictly lazily when bound to `environment_lighting` or `reflection_probe`).
    pub(super) prefiltered_env: Option<(wgpu::TextureView, f32)>,
    /// Deferred CPU source retained ONLY on adapters that need CPU fallback for lazy LDR IBL.
    pub(super) lazy_ldr_cpu_fallback: Option<LazyLdrEnvSource>,
    /// True when `maps.sampler` uses the default repeat/trilinear sampler compatible with the
    /// shared bindless texture sampler.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) default_sampler: bool,
    pub(super) environment: environment::ImageLighting,
    pub(super) sprite_nearest: wgpu::BindGroup,
    pub(super) sprite_linear: wgpu::BindGroup,
    pub(super) bytes: usize,
    pub(super) last_used_frame: std::cell::Cell<u64>,
}
/// Deferred per-character skinning work queued during `collect_mesh_draws` and
/// finalized/uploaded only if visible in the main camera or any active shadow frustum.
pub(super) struct PendingSkinWork<'a> {
    pub(super) slot_id: usize,
    pub(super) entity: &'a RenderEntity,
    pub(super) mesh_id: MeshId,
    pub(super) skin_index: u32,
    pub(super) world: Mat4,
    pub(super) world_bounds: Option<(Vec3, Vec3)>,
    pub(super) casts_shadow: bool,
    pub(super) pose_unchanged: bool,
    pub(super) morphed: bool,
    pub(super) already_computed_in_collect: bool,
}

/// Bounded per-buffer upload cache that skips `queue.write_buffer` when a frame's
/// staged slice is byte-for-byte identical to the last upload into the same GPU buffer.
pub(super) struct UploadCache<T> {
    last: Vec<T>,
}

impl<T> Default for UploadCache<T> {
    fn default() -> Self {
        Self { last: Vec::new() }
    }
}

impl<T: Pod> UploadCache<T> {
    #[inline]
    pub(super) fn invalidate(&mut self) {
        self.last.clear();
    }

    #[cfg(test)]
    pub(super) fn record_for_test(&mut self, data: &[T], resized: bool) -> bool {
        if resized {
            self.last.clear();
        }
        if data.is_empty() {
            return false;
        }
        let bytes: &[u8] = bytemuck::cast_slice(data);
        if bytes.len() <= staging::PER_BUFFER_LIMIT {
            if !resized && bytemuck::cast_slice::<T, u8>(&self.last) == bytes {
                return false;
            }
            self.last.clear();
            self.last.extend_from_slice(data);
            true
        } else {
            if self.last.capacity() * std::mem::size_of::<T>() > staging::PER_BUFFER_LIMIT {
                self.last = Vec::new();
            } else {
                self.last.clear();
            }
            true
        }
    }

    pub(super) fn would_write(&self, data: &[T], resized: bool) -> bool {
        if data.is_empty() {
            return false;
        }
        if resized {
            return true;
        }
        let bytes: &[u8] = bytemuck::cast_slice(data);
        if bytes.len() <= staging::PER_BUFFER_LIMIT {
            !(self.last.len() >= data.len()
                && bytemuck::cast_slice::<T, u8>(&self.last[..data.len()]) == bytes)
        } else {
            true
        }
    }

    pub(super) fn write_if_changed(
        &mut self,
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
        data: &[T],
        resized: bool,
    ) -> bool {
        self.write_if_changed_with_prefix(queue, buffer, data, data.len(), resized)
            .0
    }

    /// Write `data` to `buffer` when it differs from the previous upload, returning
    /// `(any_changed, prefix_changed)` where `prefix_changed` tracks exact byte-for-byte
    /// changes within `data[..prefix_len]` (e.g., opaque shadow-caster instances before
    /// camera-sorted transparent instances).
    ///
    /// Maintains the exact invariant: for every `i < self.last.len()`, `buffer[i] == self.last[i]`.
    /// When the opaque prefix `data[..prefix_len]` is unchanged on GPU, only the changed
    /// transparent tail `data[prefix_len..]` is uploaded via `queue.write_buffer`.
    pub(super) fn write_if_changed_with_prefix(
        &mut self,
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
        data: &[T],
        prefix_len: usize,
        resized: bool,
    ) -> (bool, bool) {
        if resized {
            self.last.clear();
        }
        if data.is_empty() {
            return (false, false);
        }
        let prefix_len = prefix_len.min(data.len());
        let bytes: &[u8] = bytemuck::cast_slice(data);
        if bytes.len() <= staging::PER_BUFFER_LIMIT {
            if !resized
                && self.last.len() >= data.len()
                && bytemuck::cast_slice::<T, u8>(&self.last[..data.len()]) == bytes
            {
                return (false, false);
            }
            let prefix_unchanged = !resized
                && self.last.len() >= prefix_len
                && bytemuck::cast_slice::<T, u8>(&self.last[..prefix_len])
                    == bytemuck::cast_slice::<T, u8>(&data[..prefix_len]);
            if prefix_unchanged {
                if prefix_len == data.len() {
                    return (false, false);
                }
                let offset = prefix_len * std::mem::size_of::<T>();
                queue.write_buffer(buffer, offset as u64, &bytes[offset..]);
                if self.last.len() >= data.len() {
                    self.last[prefix_len..data.len()].copy_from_slice(&data[prefix_len..]);
                } else {
                    self.last.truncate(prefix_len);
                    self.last.extend_from_slice(&data[prefix_len..]);
                }
                return (true, false);
            }
            queue.write_buffer(buffer, 0, bytes);
            if self.last.len() >= data.len() {
                self.last[..data.len()].copy_from_slice(data);
            } else {
                self.last.clear();
                self.last.extend_from_slice(data);
            }
            (true, true)
        } else {
            if self.last.capacity() * std::mem::size_of::<T>() > staging::PER_BUFFER_LIMIT {
                self.last = Vec::new();
            } else {
                self.last.clear();
            }
            queue.write_buffer(buffer, 0, bytes);
            (true, true)
        }
    }

    /// Compare and upload only the disjoint tail `data[range_start..]` at byte offset
    /// `range_start * size_of::<T>()`, assuming `data[..range_start]` is already live in `buffer`.
    /// Returns `true` if a `queue.write_buffer` call was issued.
    pub(super) fn write_tail_if_changed(
        &mut self,
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
        data: &[T],
        range_start: usize,
        resized: bool,
    ) -> bool {
        if resized {
            return self
                .write_if_changed_with_prefix(queue, buffer, data, range_start, true)
                .0;
        }
        if range_start >= data.len() {
            return false;
        }
        let total_bytes = std::mem::size_of_val(data);
        let tail = &data[range_start..];
        let tail_bytes: &[u8] = bytemuck::cast_slice(tail);
        if total_bytes <= staging::PER_BUFFER_LIMIT && self.last.len() >= range_start {
            if self.last.len() >= data.len()
                && bytemuck::cast_slice::<T, u8>(&self.last[range_start..data.len()]) == tail_bytes
            {
                return false;
            }
            let offset = range_start * std::mem::size_of::<T>();
            queue.write_buffer(buffer, offset as u64, tail_bytes);
            if self.last.len() >= data.len() {
                self.last[range_start..data.len()].copy_from_slice(tail);
            } else {
                self.last.truncate(range_start);
                self.last.extend_from_slice(tail);
            }
            true
        } else {
            if self.last.capacity() * std::mem::size_of::<T>() > staging::PER_BUFFER_LIMIT {
                self.last = Vec::new();
            } else {
                self.last.clear();
            }
            let offset = range_start * std::mem::size_of::<T>();
            queue.write_buffer(buffer, offset as u64, tail_bytes);
            true
        }
    }
}
#[derive(serde::Serialize)]
pub(super) struct ViewReceipt {
    pub(super) id: String,
    pub(super) size: [u32; 2],
    pub(super) instances: usize,
    pub(super) mesh_batches: usize,
    pub(super) lod_culled: usize,
    pub(super) sprite_visibility: sprites::VisibilityStatistics,
    pub(super) gpu_particles: Vec<serde_json::Value>,
    pub(super) sprite_batches: u32,
    pub(super) post_passes: usize,
}
#[derive(serde::Serialize)]
pub(super) struct InstanceSetReceipt {
    pub(super) entity: String,
    pub(super) table_count: usize,
    pub(super) visible: [u32; 2],
    pub(super) parts: usize,
    pub(super) static_buffer_bytes: usize,
    pub(super) culled: bool,
}

pub(super) const MAX_BATCH_LODS: usize = 4;

/// Multi-LOD geometry & distance-threshold specification for GPU compute distance-based
/// Mesh LOD selection (`gpu_cull.wgsl`) with deterministic CPU fallback on WebGL2.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct BatchLodChain {
    pub(super) count: u8,
    pub(super) geometries: [Geometry; MAX_BATCH_LODS],
    /// `[t1, t2, t3, f32::MAX]` matching `MeshLodDefinition::levels[1..].min_distance`.
    pub(super) thresholds: [f32; MAX_BATCH_LODS],
}

pub(crate) struct Batch {
    pub(super) static_instances: Option<wgpu::Buffer>,
    /// Monotonic identifier for `static_instances` (`0` for dynamic batches).
    pub(super) static_buffer_id: u64,
    /// Precomputed GPU storage buffer of per-instance world AABBs for large static `InstanceSet`s.
    pub(super) static_bounds: Option<wgpu::Buffer>,
    /// Optional multi-LOD chain (`2..=4` levels) resolved per-instance on GPU when supported.
    pub(super) lod_chain: Option<BatchLodChain>,
    pub(super) casts_shadow: bool,
    /// `true` when this batch holds moving/dynamic entities (or deformed/burst meshes),
    /// `false` for stationary static batches and immutable `InstanceSet`s.
    pub(super) is_dynamic: bool,
    /// Conservative world AABB `(min, max)` for main-camera and shadow frustum culling.
    /// `None` for skinned, morphed, or vertex-deformed batches (never culled).
    pub(super) world_bounds: Option<(Vec3, Vec3)>,
    pub(super) skin: Option<usize>,
    pub(super) morph: Option<crate::morph_gpu::GpuMorphBinding>,
    pub(super) material: Arc<MaterialKey>,
    pub(super) material_slot: usize,
    /// `Some(slot)` when this batch is eligible for the native bindless material table +
    /// texture-array path; `None` falls back to standard per-material bind groups.
    pub(super) bindless_material_slot: Option<u32>,
    /// Bindless material slot pre-baked into `static_instances` `normal[2][3]` when built.
    pub(super) baked_bindless_slot: Option<u32>,
    /// True when any instance in this batch carries the MOLDPAK1 procedural terrain splatmap flag.
    pub(super) has_splatmap: bool,
    pub(super) blended: bool,
    /// True when the entire batch is single-sided, non-cutout, positive-determinant,
    /// and non-LOD-fading so it can use hardware backface culling + early-Z (`opaque_culled`).
    pub(super) cull_back: bool,
    pub(super) geometry: Geometry,
    pub(super) start: u32,
    pub(super) end: u32,
}

pub(super) enum TransparentDraw<'a> {
    Mesh(usize),
    Particles(sprites::QuadBatch<'a>),
    Trail(trails::Batch<'a>),
}

impl TransparentDraw<'_> {
    pub(super) fn additive(&self) -> bool {
        match self {
            Self::Mesh(_) => false,
            Self::Particles(batch) => batch.additive,
            Self::Trail(batch) => batch.additive,
        }
    }
}

pub(super) struct TiledMeshPipelines {
    pub(super) opaque: pipelines::VertexPipelinePair,
    pub(super) opaque_culled: pipelines::VertexPipelinePair,
    pub(super) blend: pipelines::VertexPipelinePair,
}

pub(super) struct ScenePipelines {
    pub(super) soft_depth: pipelines::VertexPipelinePair,
    pub(super) outline_depth: pipelines::VertexPipelinePair,
    /// The outline prepass with the extra normal target (crease lines).
    pub(super) outline_normals: pipelines::VertexPipelinePair,
    pub(super) opaque: pipelines::VertexPipelinePair,
    pub(super) opaque_culled: pipelines::VertexPipelinePair,
    pub(super) blend: pipelines::VertexPipelinePair,
    pub(super) grid: wgpu::RenderPipeline,
    pub(super) particles: wgpu::RenderPipeline,
    pub(super) additive_particles: wgpu::RenderPipeline,
    pub(super) sprites: wgpu::RenderPipeline,
    pub(super) additive_sprites: wgpu::RenderPipeline,
    /// `alpha: cutout` pixel sprites: the lit pass and the two outline prepass shapes.
    pub(super) sprites_cutout: wgpu::RenderPipeline,
    pub(super) sprites_cutout_outline: wgpu::RenderPipeline,
    pub(super) sprites_cutout_outline_normals: wgpu::RenderPipeline,
    pub(super) trails: wgpu::RenderPipeline,
    pub(super) additive_trails: wgpu::RenderPipeline,
    pub(super) trails_xy: wgpu::RenderPipeline,
    pub(super) additive_trails_xy: wgpu::RenderPipeline,
}

/// Distinct materials of recent views. Groups and batches share one key each instead of
/// copying about 1 KiB per draw.
#[derive(Default)]
pub(super) struct MaterialInterner {
    ids: FastMap<Arc<MaterialKey>, MaterialId>,
    pub(super) keys: Vec<Arc<MaterialKey>>,
}

impl MaterialInterner {
    pub(super) fn intern(&mut self, key: &MaterialKey) -> MaterialId {
        if let Some(&id) = self.ids.get(key) {
            return id;
        }
        let id = MaterialId::from_index(self.keys.len());
        let key = Arc::new(*key);
        self.keys.push(Arc::clone(&key));
        self.ids.insert(key, id);
        id
    }
    /// `MaterialKey` equality ignores a dormant toon block, but draw sorting and uniform
    /// upload read it, so a caller whose block differs gets its own copy.
    pub(super) fn handle(&self, id: MaterialId, key: &MaterialKey) -> Arc<MaterialKey> {
        let shared = &self.keys[id.index()];
        if shared.toon_parameters == key.toon_parameters {
            Arc::clone(shared)
        } else {
            Arc::new(*key)
        }
    }
    pub(super) fn share(&mut self, key: &MaterialKey) -> Arc<MaterialKey> {
        let id = self.intern(key);
        self.handle(id, key)
    }
    /// Drop every key once they exceed `limit` bytes. Ids from before this call are invalid.
    pub(super) fn recycle(&mut self, limit: usize) {
        if self.keys.len() * std::mem::size_of::<MaterialKey>() > limit {
            *self = Self::default();
        }
    }
}

pub(super) type GroupKey = (
    Geometry,
    MaterialId,
    Option<usize>,
    Option<crate::morph_gpu::GpuMorphBinding>,
);
pub(super) type TransparentPending<'a> = (
    f32,
    (
        Geometry,
        MaterialKey,
        Option<usize>,
        Option<crate::morph_gpu::GpuMorphBinding>,
        Instance,
        &'a str,
        usize,
    ),
);

pub(super) fn fill_quad_batches<'a>(
    quads: &[sprites::Quad<'a>],
    offset: u32,
    out: &mut Vec<sprites::QuadBatch<'a>>,
) {
    for (index, quad) in quads.iter().enumerate() {
        let pos = offset + index as u32;
        if let Some(last) = out.last_mut()
            && last.texture == quad.texture
            && last.linear == quad.linear
            && last.additive == quad.additive
            && last.surface == quad.surface
            && last.normal_texture == quad.normal_texture
            && last.emissive_texture == quad.emissive_texture
            && last.receiver_material == quad.receiver_material
        {
            last.end = pos + 1;
            continue;
        }
        out.push(sprites::QuadBatch {
            texture: quad.texture,
            surface: quad.surface,
            normal_texture: quad.normal_texture,
            emissive_texture: quad.emissive_texture,
            receiver_material: quad.receiver_material,
            linear: quad.linear,
            additive: quad.additive,
            start: pos,
            end: pos + 1,
        });
    }
}

pub(super) fn fill_xy_draws<'a>(
    quads: &[sprites::Quad<'a>],
    chunks: &[trails::Chunk<'a>],
    out: &mut Vec<trails::XyDraw<'a>>,
    order_scratch: &mut Vec<trails::XyMergeEntry<'a>>,
) {
    trails::fill_xy_draws_merged_with_scratch(quads, chunks, out, order_scratch);
}

#[derive(serde::Serialize)]
pub(super) struct MeshLodReceipt {
    pub(super) entity: String,
    pub(super) asset: Option<String>,
    pub(super) fade: f32,
}

#[derive(serde::Serialize)]
pub(super) struct TerrainReceipt {
    pub(super) entity: String,
    pub(super) source: String,
    pub(super) tier: usize,
    pub(super) blend: f32,
    pub(super) triangles: u32,
}

/// Single-pass presence summary over a frame's entity slice so absent 3D/2D
/// subsystems skip redundant full-scene scans without altering validation semantics.
#[derive(Clone, Copy, Default)]
pub(crate) struct EntityPresence {
    pub(super) lod: bool,
    pub(super) mesh_lod: bool,
    pub(super) skin: bool,
    pub(super) morph: bool,
    pub(super) debug_draw: bool,
    pub(super) gpu_particles: bool,
    pub(super) gpu_particle_state: bool,
    pub(super) procedural_mesh: bool,
    pub(super) terrain: bool,
    pub(super) render_pipeline: bool,
    pub(super) render_pipeline_count: u32,
    pub(super) view_texture: bool,
    pub(super) decal: bool,
    pub(super) instance_set: bool,
    pub(super) instance_burst: bool,
    pub(super) vat_crowd: bool,
    pub(super) light: bool,
    pub(super) first_light: usize,
    pub(super) light2d: bool,
    pub(super) sprite_or_tilemap: bool,
    pub(super) environment: bool,
    pub(super) surface: bool,
    pub(super) outline: bool,
    pub(super) toon: bool,
    pub(super) pixel_snap: bool,
    pub(super) pixel_sprite: bool,
}
impl EntityPresence {
    pub(super) fn scan(entities: &[RenderEntity]) -> Self {
        let mut p = Self {
            first_light: entities.len(),
            ..Self::default()
        };
        for (idx, e) in entities.iter().enumerate() {
            p.lod |= e.lod.is_some();
            p.mesh_lod |= e.mesh_lod.is_some();
            p.skin |= e.skin.is_some();
            p.morph |= e.morph_weights.is_some();
            p.debug_draw |= e.debug_draw.is_some();
            p.gpu_particles |= e.gpu_particle_emitter.is_some();
            p.gpu_particle_state |= e.gpu_particle_state.is_some();
            p.procedural_mesh |= e.procedural_mesh.is_some();
            p.terrain |= e.terrain.is_some();
            if e.render_pipeline.is_some() {
                p.render_pipeline = true;
                p.render_pipeline_count = p.render_pipeline_count.saturating_add(1);
            }
            p.view_texture |= e.view_texture.is_some();
            p.decal |= e.decal.is_some();
            p.instance_set |= e.instance_set.is_some();
            p.instance_burst |= e.instance_burst.is_some();
            p.vat_crowd |= e.vat_crowd.is_some();
            if e.light.is_some() {
                if !p.light {
                    p.first_light = idx;
                }
                p.light = true;
            }
            p.light2d |= e.light2d.is_some()
                || e.light2d_environment.is_some()
                || e.light2d_occluder.is_some()
                || e.light2d_receiver.is_some();
            p.sprite_or_tilemap |=
                e.sprite.is_some() || e.tilemap.is_some() || e.sprite_skin.is_some();
            p.environment |= e.environment_lighting.is_some()
                || e.reflection_probe.is_some()
                || e.lightmap.is_some();
            p.surface |= e.surface.is_some();
            if let Some(features) = &e.material_features {
                p.outline |= features.outline.is_some();
                p.toon |= features.toon.is_some()
                    || features.shading == engine_model::MaterialShading::Toon;
            }
            p.pixel_snap |= e.pixel_snap.is_some();
            if !p.pixel_sprite
                && e.active
                && e.sprite_skin.is_none()
                && e.sprite
                    .as_deref()
                    .is_some_and(engine_core::Sprite::is_pixel_sprite)
            {
                p.pixel_sprite = true;
            }
        }
        p
    }
}

/// Which vertex buffer is currently bound to slot 1 (instance transforms/materials).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InstanceBufferSource {
    Dynamic,
    Static(u64),
    GpuCulled,
}

/// Which vertex/index buffer pair is currently bound to slot 0 and the index slot.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum GeometryBufferSource {
    MegaBuffer,
    PerMesh(Geometry),
    PreSkinned(Geometry),
}

/// Deduplicates redundant pipeline, bind-group, and buffer binds within one render pass.
#[derive(Default)]
pub(super) struct BatchPassState {
    pub(super) program: Option<Option<ProgramId>>,
    pub(super) permutation: Option<program_shader::ShaderPermutation>,
    pub(super) cull_back: Option<bool>,
    pub(super) bindless: Option<bool>,
    pub(super) compact_vertex: Option<bool>,
    pub(super) material_slot: Option<usize>,
    pub(super) skin: Option<Option<usize>>,
    pub(super) morph: Option<Option<crate::morph_gpu::GpuMorphBinding>>,
    pub(super) instance_source: Option<InstanceBufferSource>,
    pub(super) geometry_source: Option<GeometryBufferSource>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TransparentPipelineKey {
    Particles {
        program: Option<ProgramId>,
        additive: bool,
    },
    Trail {
        program: Option<ProgramId>,
        dimension: engine_features::TrailDimension,
        additive: bool,
    },
    Mesh,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TransparentGroup1<'a> {
    Shadow,
    Texture { id: Option<&'a str>, linear: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TransparentVertex0 {
    Particles,
    Trails,
    Mesh,
}

/// Deduplicates pipeline, bind-group, and vertex-buffer binds across mixed
/// transparent draws (particles, trails, and transparent meshes) in one pass.
#[derive(Default)]
pub(super) struct TransparentPassState<'a> {
    pub(super) pipeline: Option<TransparentPipelineKey>,
    pub(super) camera_bound: bool,
    pub(super) group1: Option<TransparentGroup1<'a>>,
    pub(super) material_slot: Option<usize>,
    pub(super) soft_bound: bool,
    pub(super) vertex0: Option<TransparentVertex0>,
    pub(super) mesh_state: BatchPassState,
}

pub(super) type SpriteMaterialCacheKey = (
    Option<usize>,
    Option<TextureId>,
    Option<TextureId>,
    sprites::SpriteReceiverMaterial,
);

#[derive(Clone, Copy)]
pub(super) struct GroupSpan {
    pub(super) head: u32,
    pub(super) tail: u32,
    pub(super) len: u32,
}

impl GroupSpan {
    const EMPTY: Self = Self {
        head: u32::MAX,
        tail: u32::MAX,
        len: 0,
    };
}

/// Flat zero-alloc-in-steady-state scratch pool for grouping opaque 3D mesh instances by batch key.
/// Replaces per-group `Vec<Instance>` heap allocations with three contiguous reusable buffers
/// bounded by `staging::PER_BUFFER_LIMIT`, eliminating both cold per-group allocations and any
/// fixed group-count truncation cliff on scenes with >256 distinct material/mesh groups.
/// Same-frame cache of extracted punctual lights and local shadow projections across views
/// sharing an immutable `&[RenderEntity]` slice.
#[derive(Clone)]
pub(super) struct FrameLightsCache {
    pub(super) entities_ptr: usize,
    pub(super) entities_len: usize,
    pub(super) tiled_mode: bool,
    pub(super) lights: [lighting::LightUniform; lighting::MAX_LIGHTS],
    pub(super) tiled_lights: Vec<lighting::LightUniform>,
    pub(super) light_count: usize,
    pub(super) local_plan: local_shadows::Plan,
}

/// Exact shadow-relevant descriptor for one opaque shadow-casting batch.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ShadowCasterBatchDesc {
    pub(super) geometry: Geometry,
    pub(super) static_buffer_id: u64,
    pub(super) start: u32,
    pub(super) end: u32,
    pub(super) lod_count: u8,
    pub(super) lod_geometries: [Geometry; MAX_BATCH_LODS],
    pub(super) lod_thresholds_bits: [u32; MAX_BATCH_LODS],
    pub(super) camera_eye_bits: [u32; 3],
    pub(super) skin_slot: u32,
    pub(super) skin_pose_revision: u64,
    pub(super) morph: Option<crate::morph_gpu::GpuMorphBinding>,
    pub(super) alpha_mode_bits: u32,
    pub(super) alpha_cutoff_bits: u32,
    pub(super) base_color_texture: TextureKey,
    pub(super) base_uv_transform: [u32; 8],
    pub(super) has_program: bool,
}

/// Exact custom-program state for shadow-casting batches with an authored surface program.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ShadowProgramCasterDesc {
    pub(super) batch_ordinal: u32,
    pub(super) program: ProgramId,
    pub(super) emissive: [u32; 3],
    pub(super) parameters: [u32; 64],
    pub(super) textures: [TextureKey; 4],
    pub(super) data: [bool; 4],
    pub(super) presentation_time_bits: u32,
}

/// Static shadow-caster signature shared across all tiles in a frame.
/// Remains unchanged when only dynamic actors move so static shadow maps and
/// unaffected local shadow-atlas faces are never invalidated!
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ShadowStaticSignature {
    pub(super) static_caster_revision: u64,
    /// Moves with `static_caster_revision`, except when only the ends of instance-buffer
    /// batches changed, as they do when an entity is promoted to the dynamic tier.
    pub(super) other_caster_revision: u64,
    pub(super) static_opaque_instance_revision: u64,
    pub(super) instance_buffer_generation: u64,
    pub(super) geometry_generation: u64,
    pub(super) material_alpha_test_generation: u64,
    pub(super) instance_set_generation: u64,
    pub(super) programs_epoch: u64,
}

/// Per-tile dynamic shadow-caster signature computed ONLY over dynamic shadow
/// casters whose world AABB intersects this tile's frustum (plus unbounded dynamic
/// casters). Equals [`Self::EMPTY`] when zero dynamic casters overlap the tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ShadowDynamicTileSignature {
    pub(super) overlapping_instances: u32,
    pub(super) content_hash: [u64; 2],
    pub(super) skin_pool_generation: u64,
    pub(super) morph_pool_generation: u64,
    pub(super) morph_data_revision: u64,
}

impl ShadowDynamicTileSignature {
    pub(super) const EMPTY: Self = Self {
        overlapping_instances: 0,
        content_hash: [0, 0],
        skin_pool_generation: 0,
        morph_pool_generation: 0,
        morph_data_revision: 0,
    };
}

/// Exact, collision-free invalidation key for one cached directional shadow cascade
/// or local shadow-atlas face tile, partitioned into static vs per-tile dynamic signatures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ShadowTileKey {
    pub(super) projection_bits: [[u32; 4]; 4],
    pub(super) static_signature: ShadowStaticSignature,
    pub(super) dynamic_signature: ShadowDynamicTileSignature,
    pub(super) target_generation: u64,
    pub(super) target_dims: [u32; 2],
    pub(super) cascade_count: u32,
    pub(super) gpu_cull_active: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct StaticShadowTileKey {
    pub(super) projection_bits: [[u32; 4]; 4],
    pub(super) static_signature: ShadowStaticSignature,
    pub(super) target_generation: u64,
    pub(super) target_dims: [u32; 2],
    pub(super) cascade_count: u32,
    pub(super) gpu_cull_active: bool,
}

#[derive(Clone, Copy)]
pub(super) struct CachedStaticShadowTile {
    pub(super) key: StaticShadowTileKey,
    pub(super) culled_draws: u32,
    pub(super) culled_instances: u32,
}

#[derive(Clone, Copy)]
pub(super) struct CachedShadowTile {
    pub(super) key: ShadowTileKey,
    pub(super) culled_draws: u32,
    pub(super) culled_instances: u32,
    pub(super) last_dynamic_revision: u64,
}

/// Persistent cross-frame and cross-view cache for directional shadow cascades and
/// local shadow-atlas faces. Clean tiles skip uniform uploads, BVH/GPU cull work,
/// and GPU rasterization passes while retaining exact depth contents in VRAM; tiles
/// whose static casters are unchanged while dynamic actors move reuse a lazily-backed
/// static depth texture via `copy_texture_to_texture` and rasterize only dynamic casters.
pub(super) struct ShadowMapCache {
    pub(super) enabled: bool,
    pub(super) static_copy_supported: bool,
    pub(super) directional_initialized: bool,
    pub(super) local_initialized: bool,
    pub(super) directional_target_generation: u64,
    pub(super) local_target_generation: u64,
    pub(super) directional_cascades: [Option<CachedShadowTile>; 2],
    pub(super) local_faces: [Option<CachedShadowTile>; local_shadows::MAX_FACES],
    pub(super) static_directional_texture: Option<(wgpu::Texture, wgpu::TextureView, [u32; 2])>,
    pub(super) static_directional_initialized: bool,
    pub(super) static_directional_cascades: [Option<CachedStaticShadowTile>; 2],
    pub(super) static_local_texture: Option<(wgpu::Texture, wgpu::TextureView, u32)>,
    pub(super) static_local_initialized: bool,
    pub(super) static_local_faces: [Option<CachedStaticShadowTile>; local_shadows::MAX_FACES],
    pub(super) static_caster_revision: u64,
    pub(super) other_caster_revision: u64,
    pub(super) cached_static_batches: Vec<ShadowCasterBatchDesc>,
    pub(super) cached_static_programs: Vec<ShadowProgramCasterDesc>,
    pub(super) scratch_static_batches: Vec<ShadowCasterBatchDesc>,
    pub(super) scratch_static_programs: Vec<ShadowProgramCasterDesc>,
    pub(super) scratch_dynamic_visible: Vec<(usize, bool)>,
    pub(super) shadow_passes_rendered: u64,
    pub(super) shadow_passes_skipped_cached: u64,
    pub(super) directional_cascades_rendered: u64,
    pub(super) directional_cascades_skipped_cached: u64,
    pub(super) local_shadow_faces_rendered: u64,
    pub(super) local_shadow_faces_skipped_cached: u64,
    pub(super) static_shadow_faces_preserved: u64,
    pub(super) static_shadow_copy_reuses: u64,
    pub(super) static_shadow_bakes: u64,
    pub(super) shadow_uniform_uploads: u64,
    pub(super) shadow_uniform_uploads_skipped: u64,
}

impl Default for ShadowMapCache {
    fn default() -> Self {
        Self::new(false)
    }
}

impl ShadowMapCache {
    pub(super) fn new(static_copy_supported: bool) -> Self {
        Self {
            enabled: true,
            static_copy_supported,
            directional_initialized: false,
            local_initialized: false,
            directional_target_generation: 0,
            local_target_generation: 0,
            directional_cascades: [None; 2],
            local_faces: [None; local_shadows::MAX_FACES],
            static_directional_texture: None,
            static_directional_initialized: false,
            static_directional_cascades: [None; 2],
            static_local_texture: None,
            static_local_initialized: false,
            static_local_faces: [None; local_shadows::MAX_FACES],
            static_caster_revision: 0,
            other_caster_revision: 0,
            cached_static_batches: Vec::new(),
            cached_static_programs: Vec::new(),
            scratch_static_batches: Vec::new(),
            scratch_static_programs: Vec::new(),
            scratch_dynamic_visible: Vec::new(),
            shadow_passes_rendered: 0,
            shadow_passes_skipped_cached: 0,
            directional_cascades_rendered: 0,
            directional_cascades_skipped_cached: 0,
            local_shadow_faces_rendered: 0,
            local_shadow_faces_skipped_cached: 0,
            static_shadow_faces_preserved: 0,
            static_shadow_copy_reuses: 0,
            static_shadow_bakes: 0,
            shadow_uniform_uploads: 0,
            shadow_uniform_uploads_skipped: 0,
        }
    }

    pub(super) fn invalidate_all(&mut self) {
        self.directional_cascades = [None; 2];
        self.local_faces = [None; local_shadows::MAX_FACES];
        self.static_directional_cascades = [None; 2];
        self.static_local_faces = [None; local_shadows::MAX_FACES];
        self.cached_static_batches.clear();
        self.cached_static_programs.clear();
        self.static_caster_revision = self.static_caster_revision.wrapping_add(1);
    }

    pub(super) fn invalidate_directional(&mut self, reallocated: bool) {
        self.directional_cascades = [None; 2];
        self.static_directional_cascades = [None; 2];
        if reallocated {
            self.directional_initialized = false;
            self.static_directional_texture = None;
            self.static_directional_initialized = false;
            self.directional_target_generation = self.directional_target_generation.wrapping_add(1);
        }
    }

    pub(super) fn invalidate_local(&mut self, reallocated: bool) {
        self.local_faces = [None; local_shadows::MAX_FACES];
        self.static_local_faces = [None; local_shadows::MAX_FACES];
        if reallocated {
            self.local_initialized = false;
            self.static_local_texture = None;
            self.static_local_initialized = false;
            self.local_target_generation = self.local_target_generation.wrapping_add(1);
        }
    }
}

#[derive(Default)]
pub(super) struct GroupListPool {
    pub(super) instances: Vec<Instance>,
    pub(super) bounds: Vec<Option<(Vec3, Vec3)>>,
    pub(super) next: Vec<u32>,
    pub(super) spans: Vec<GroupSpan>,
}

impl GroupListPool {
    pub(super) fn total_len(&self) -> usize {
        self.instances.len()
    }

    pub(super) fn push(
        &mut self,
        slot: usize,
        instance: Instance,
        world_bounds: Option<(Vec3, Vec3)>,
    ) {
        if slot >= self.spans.len() {
            self.spans.resize(slot + 1, GroupSpan::EMPTY);
        }
        let idx = self.instances.len() as u32;
        self.instances.push(instance);
        self.bounds.push(world_bounds);
        self.next.push(u32::MAX);
        let span = &mut self.spans[slot];
        if span.len == 0 {
            span.head = idx;
            span.tail = idx;
            span.len = 1;
        } else {
            self.next[span.tail as usize] = idx;
            span.tail = idx;
            span.len += 1;
        }
    }

    pub(super) fn extend_into(
        &self,
        slot: usize,
        out: &mut Vec<Instance>,
        out_bounds: &mut Vec<(Vec3, Vec3)>,
        collect_bounds: bool,
    ) -> Option<(Vec3, Vec3)> {
        let &span = self.spans.get(slot)?;
        if span.len == 0 {
            return None;
        }
        let mut bmin = Vec3::splat(f32::INFINITY);
        let mut bmax = Vec3::splat(f32::NEG_INFINITY);
        let mut all_precomputed = collect_bounds;
        if span.tail - span.head + 1 == span.len {
            let range = span.head as usize..=span.tail as usize;
            out.extend_from_slice(&self.instances[range.clone()]);
            if collect_bounds {
                for b in &self.bounds[range] {
                    if let Some((imin, imax)) = *b {
                        out_bounds.push((imin, imax));
                        bmin = bmin.min(imin);
                        bmax = bmax.max(imax);
                    } else {
                        all_precomputed = false;
                        break;
                    }
                }
            }
        } else {
            out.reserve(span.len as usize);
            let mut cur = span.head;
            while cur != u32::MAX {
                let idx = cur as usize;
                out.push(self.instances[idx]);
                if all_precomputed {
                    if let Some((imin, imax)) = self.bounds[idx] {
                        out_bounds.push((imin, imax));
                        bmin = bmin.min(imin);
                        bmax = bmax.max(imax);
                    } else {
                        all_precomputed = false;
                    }
                }
                cur = self.next[idx];
            }
        }
        if !all_precomputed && collect_bounds {
            // Leave out_bounds ready for the caller's fallback bounds pass.
            return None;
        }
        all_precomputed.then_some((bmin, bmax))
    }

    pub(super) fn recycle(&mut self, limit_bytes: usize) {
        self.instances.clear();
        if self.instances.capacity() * std::mem::size_of::<Instance>() > limit_bytes {
            self.instances = Vec::new();
        }
        self.bounds.clear();
        if self.bounds.capacity() * std::mem::size_of::<Option<(Vec3, Vec3)>>() > limit_bytes {
            self.bounds = Vec::new();
        }
        self.next.clear();
        if self.next.capacity() * std::mem::size_of::<u32>() > limit_bytes {
            self.next = Vec::new();
        }
        self.spans.clear();
        if self.spans.capacity() * std::mem::size_of::<GroupSpan>() > limit_bytes {
            self.spans = Vec::new();
        }
    }
}

/// Parallel-precomputed world transform, packed GPU instance, and optional primitive world AABB
/// for a single `RenderEntity`.
#[derive(Clone, Copy)]
pub(super) struct PreparedTransform {
    pub(super) world: Mat4,
    pub(super) instance: Instance,
    pub(super) world_bounds: Option<(Vec3, Vec3)>,
}

/// Bounds-computation work item mapping a dynamic opaque batch to its instance slice and local AABB.
#[derive(Clone, Copy)]
pub(super) struct BoundsSpan {
    pub(super) batch_idx: usize,
    pub(super) start: u32,
    pub(super) end: u32,
    pub(super) local_min: Vec3,
    pub(super) local_max: Vec3,
}

/// Pre-queried shadow frustum work item reused across frames in `ViewContainers` so
/// directional cascades and local shadow faces share one unified GPU cull compute pass
/// with zero per-frame heap allocations.
#[derive(Clone, Copy)]
pub(super) struct ShadowFrustumWork {
    pub(super) slot: render_bundle::ShadowBundleSlot,
    pub(super) projection: Mat4,
    pub(super) frustum: gpu_bounds::FrustumPlanes,
    pub(super) visible_start: usize,
    pub(super) visible_end: usize,
    pub(super) bvh_culled_draws: u32,
    pub(super) bvh_culled_instances: u32,
}

#[derive(Default)]
pub(super) struct ViewContainers {
    pub(super) group_map: FastMap<GroupKey, usize>,
    pub(super) group_keys: Vec<GroupKey>,
    /// Material of each group, parallel to `group_keys`.
    pub(super) group_materials: Vec<Arc<MaterialKey>>,
    pub(super) materials: MaterialInterner,
    pub(super) group_material_ids: Vec<u32>,
    pub(super) group_lists: GroupListPool,
    pub(super) group_order: Vec<usize>,
    pub(super) visible_opaque: Vec<(usize, bool)>,
    pub(super) opaque_sort_keys: Vec<u64>,
    pub(super) lod_bucket_indices: [Vec<usize>; MAX_BATCH_LODS],
    pub(super) visible_shadow_batches: Vec<(usize, bool)>,
    pub(super) shadow_frustum_visible: Vec<(usize, bool)>,
    pub(super) shadow_frustums: Vec<ShadowFrustumWork>,
    pub(super) shadow_cull_frustums: Vec<gpu_cull::ShadowCullFrustum>,
    pub(super) pending_skins: Vec<PendingSkinWork<'static>>,
    pub(super) skin_scratch: Vec<Mat4>,
    pub(super) skin_shadow_frustums: Vec<gpu_bounds::FrustumPlanes>,
    pub(super) visible_instances: Vec<u32>,
    pub(super) bundle_ops: Vec<render_bundle::BundleDrawOp>,
    pub(super) bundle_op_batches: Vec<usize>,
    pub(super) bounds_spans: Vec<BoundsSpan>,
    pub(super) batches: Vec<Batch>,
    pub(super) sprite_materials: Vec<MaterialKey>,
    pub(super) sprite_material_used: Vec<bool>,
    pub(super) sprite_material_slots: Vec<usize>,
    pub(super) sprite_material_cache: FastMap<SpriteMaterialCacheKey, usize>,
    pub(super) xy_materials: Vec<usize>,
    pub(super) cutout_materials: Vec<usize>,
    pub(super) transparent_materials: Vec<Option<usize>>,
    pub(super) material_keys: FastSet<MaterialKey>,
    pub(super) post_materials: Vec<MaterialKey>,
    pub(super) post_material_slots: Vec<usize>,
    pub(super) lines: Vec<LineVertex>,
    pub(super) gpu_visible: Vec<&'static str>,
    pub(super) hidden_emitters: Vec<&'static str>,
    pub(super) effect_surfaces: Vec<(&'static str, &'static engine_model::SurfaceDefinition)>,
    pub(super) xy_draws: Vec<trails::XyDraw<'static>>,
    pub(super) xy_merge_order: Vec<trails::XyMergeEntry<'static>>,
    pub(super) environment_probes: Vec<environment::Probe<'static>>,
    pub(super) cutout_batches: Vec<sprites::QuadBatch<'static>>,
    pub(super) sprite_quads: Vec<sprites::Quad<'static>>,
    pub(super) sprite_batch_chunks: Vec<Vec<sprites::Quad<'static>>>,
    pub(super) sprite_sort_keys: Vec<sprites::QuadSortKey>,
    pub(super) transparent_sort_order: Vec<u32>,
    pub(super) transparent: Vec<TransparentPending<'static>>,
    pub(super) transparent_order: Vec<particles::TransparentEntry<'static>>,
    pub(super) transparent_draws: Vec<TransparentDraw<'static>>,
    pub(super) mesh_particles: Vec<RenderEntity>,
    pub(super) instance_world_bounds: Vec<(Vec3, Vec3)>,
    pub(super) decal_source: Vec<[Vec3; 3]>,
    pub(super) lighting2d_scratch: Option<Box<lighting2d::Uniforms>>,
    pub(super) trail_scratch: trails::Scratch,
    pub(super) trail_chunks: Vec<trails::Chunk<'static>>,
}

impl ViewContainers {
    pub(super) fn recycle(&mut self) {
        self.recycle_with_preserved(None);
    }

    pub(super) fn recycle_with_preserved(&mut self, preserve: Option<(usize, usize)>) {
        self.group_map.clear();
        self.group_keys.clear();
        self.group_materials.clear();
        self.materials.recycle(staging::PER_BUFFER_LIMIT);
        self.group_material_ids.clear();
        self.group_lists.recycle(staging::PER_BUFFER_LIMIT);
        self.group_order.clear();
        self.visible_opaque.clear();
        if self.visible_opaque.capacity() * std::mem::size_of::<(usize, bool)>()
            > staging::PER_BUFFER_LIMIT
        {
            self.visible_opaque = Vec::new();
        }
        self.opaque_sort_keys.clear();
        if self.opaque_sort_keys.capacity() * std::mem::size_of::<u64>() > staging::PER_BUFFER_LIMIT
        {
            self.opaque_sort_keys = Vec::new();
        }
        for bucket in &mut self.lod_bucket_indices {
            bucket.clear();
            if bucket.capacity() * std::mem::size_of::<usize>() > staging::PER_BUFFER_LIMIT {
                *bucket = Vec::new();
            }
        }
        self.visible_shadow_batches.clear();
        if self.visible_shadow_batches.capacity() * std::mem::size_of::<(usize, bool)>()
            > staging::PER_BUFFER_LIMIT
        {
            self.visible_shadow_batches = Vec::new();
        }
        self.shadow_frustum_visible.clear();
        if self.shadow_frustum_visible.capacity() * std::mem::size_of::<(usize, bool)>()
            > staging::PER_BUFFER_LIMIT
        {
            self.shadow_frustum_visible = Vec::new();
        }
        self.shadow_frustums.clear();
        self.shadow_cull_frustums.clear();
        self.pending_skins.clear();
        self.skin_scratch.clear();
        self.skin_shadow_frustums.clear();
        self.visible_instances.clear();
        if self.visible_instances.capacity() * std::mem::size_of::<u32>()
            > staging::PER_BUFFER_LIMIT
        {
            self.visible_instances = Vec::new();
        }
        self.bundle_ops.clear();
        if self.bundle_ops.capacity() * std::mem::size_of::<render_bundle::BundleDrawOp>()
            > staging::PER_BUFFER_LIMIT
        {
            self.bundle_ops = Vec::new();
        }
        self.bundle_op_batches.clear();
        if self.bundle_op_batches.capacity() * std::mem::size_of::<usize>()
            > staging::PER_BUFFER_LIMIT
        {
            self.bundle_op_batches = Vec::new();
        }
        self.bounds_spans.clear();
        if self.bounds_spans.capacity() * std::mem::size_of::<BoundsSpan>()
            > staging::PER_BUFFER_LIMIT
        {
            self.bounds_spans = Vec::new();
        }
        if let Some((batch_len, bounds_len)) = preserve {
            self.batches.truncate(batch_len);
            self.instance_world_bounds.truncate(bounds_len);
        } else {
            self.batches.clear();
            self.instance_world_bounds.clear();
            if self.instance_world_bounds.capacity() * std::mem::size_of::<(Vec3, Vec3)>()
                > staging::PER_BUFFER_LIMIT
            {
                self.instance_world_bounds = Vec::new();
            }
            if self.batches.capacity() * std::mem::size_of::<Batch>() > staging::PER_BUFFER_LIMIT {
                self.batches = Vec::new();
            }
        }
        self.sprite_materials.clear();
        self.sprite_material_used.clear();
        self.sprite_material_slots.clear();
        self.sprite_material_cache.clear();
        self.xy_materials.clear();
        self.cutout_materials.clear();
        self.transparent_materials.clear();
        self.material_keys.clear();
        self.post_materials.clear();
        self.post_material_slots.clear();
        self.lines.clear();
        self.sprite_sort_keys.clear();
        self.transparent_sort_order.clear();
        self.mesh_particles.clear();
        if self.mesh_particles.capacity() * std::mem::size_of::<RenderEntity>()
            > staging::PER_BUFFER_LIMIT
        {
            self.mesh_particles = Vec::new();
        }
        self.decal_source.clear();
        if self.decal_source.capacity() * std::mem::size_of::<[Vec3; 3]>()
            > staging::PER_BUFFER_LIMIT
        {
            self.decal_source = Vec::new();
        }
        // Bound oversized retained capacities to the same per-lane limit as CPU staging.
        if self.group_keys.capacity() * std::mem::size_of::<GroupKey>() > staging::PER_BUFFER_LIMIT
        {
            self.group_keys = Vec::new();
        }
        if self.group_map.capacity() * std::mem::size_of::<(GroupKey, usize)>()
            > staging::PER_BUFFER_LIMIT
        {
            self.group_map = FastMap::default();
        }
        if self.group_materials.capacity() * std::mem::size_of::<Arc<MaterialKey>>()
            > staging::PER_BUFFER_LIMIT
        {
            self.group_materials = Vec::new();
        }
        if self.material_keys.capacity() * std::mem::size_of::<MaterialKey>()
            > staging::PER_BUFFER_LIMIT
        {
            self.material_keys = FastSet::default();
        }
        if self.lines.capacity() * std::mem::size_of::<LineVertex>() > staging::PER_BUFFER_LIMIT {
            self.lines = Vec::new();
        }
        if self.gpu_visible.capacity() * std::mem::size_of::<&str>() > staging::PER_BUFFER_LIMIT {
            self.gpu_visible = Vec::new();
        }
        if self.hidden_emitters.capacity() * std::mem::size_of::<&str>() > staging::PER_BUFFER_LIMIT
        {
            self.hidden_emitters = Vec::new();
        }
        if self.effect_surfaces.capacity()
            * std::mem::size_of::<(&str, &engine_model::SurfaceDefinition)>()
            > staging::PER_BUFFER_LIMIT
        {
            self.effect_surfaces = Vec::new();
        }
        if self.transparent_order.capacity()
            * std::mem::size_of::<particles::TransparentEntry<'static>>()
            > staging::PER_BUFFER_LIMIT
        {
            self.transparent_order = Vec::new();
        }
        // Retain sprite_quads and per-worker batch chunks up to 2x MAX_2D_QUADS so
        // 16k-65k sprite + particle frames never drop and reallocate every frame.
        if self.sprite_quads.capacity() > engine_model::MAX_2D_QUADS * 2 {
            self.sprite_quads = Vec::new();
        }
        let mut retained_chunk_quads = 0usize;
        for chunk in &mut self.sprite_batch_chunks {
            chunk.clear();
            let cap = chunk.capacity();
            if retained_chunk_quads + cap > engine_model::MAX_2D_QUADS * 2 {
                *chunk = Vec::new();
            } else {
                retained_chunk_quads += cap;
            }
        }
        if self.sprite_sort_keys.capacity() * std::mem::size_of::<sprites::QuadSortKey>()
            > staging::PER_BUFFER_LIMIT
        {
            self.sprite_sort_keys = Vec::new();
        }
        if self.transparent_sort_order.capacity() * std::mem::size_of::<u32>()
            > staging::PER_BUFFER_LIMIT
        {
            self.transparent_sort_order = Vec::new();
        }
        if self.transparent_draws.capacity() * std::mem::size_of::<TransparentDraw<'static>>()
            > staging::PER_BUFFER_LIMIT
        {
            self.transparent_draws = Vec::new();
        }
        if self.xy_draws.capacity() * std::mem::size_of::<trails::XyDraw<'static>>()
            > staging::PER_BUFFER_LIMIT
        {
            self.xy_draws = Vec::new();
        }
        if self.xy_merge_order.capacity() * std::mem::size_of::<trails::XyMergeEntry<'static>>()
            > staging::PER_BUFFER_LIMIT
        {
            self.xy_merge_order = Vec::new();
        }
        if self.cutout_batches.capacity() * std::mem::size_of::<sprites::QuadBatch<'static>>()
            > staging::PER_BUFFER_LIMIT
        {
            self.cutout_batches = Vec::new();
        }
        if self.transparent.capacity() * std::mem::size_of::<TransparentPending<'static>>()
            > staging::PER_BUFFER_LIMIT
        {
            self.transparent = Vec::new();
        }
        self.trail_scratch.recycle(staging::PER_BUFFER_LIMIT);
        if self.trail_chunks.capacity() * std::mem::size_of::<trails::Chunk<'static>>()
            > staging::PER_BUFFER_LIMIT
        {
            self.trail_chunks = Vec::new();
        }
    }
}

/// View-independent transparent mesh record collected once per multi-view frame.
/// Views 1..N compute only scalar depth `(draw_center - cam_eye).dot(view_direction)` and sort.
#[derive(Clone, Copy)]
pub(super) struct SharedTransparentMesh {
    pub(super) draw_center: Vec3,
    pub(super) geometry: Geometry,
    pub(super) material: MaterialKey,
    pub(super) skin: Option<usize>,
    pub(super) morph: Option<crate::morph_gpu::GpuMorphBinding>,
    pub(super) instance: Instance,
    pub(super) entity_index: usize,
    pub(super) part_index: usize,
}

/// Per-frame shared view-independent preparation cache across secondary and primary views
/// of one `draw_entities_with_trails` call. Cleared before returning so no cross-frame
/// pointer assumptions or borrowed scene data ever persist.
#[derive(Default)]
pub(super) struct FramePrep {
    /// `(entities.as_ptr() as usize, entities.len(), exclude_view_textures)` for shared mesh/opaque prep.
    pub(super) mesh_key: Option<(usize, usize, bool)>,
    pub(super) opaque_instance_end: usize,
    pub(super) opaque_batch_end: usize,
    pub(super) opaque_bounds_end: usize,
    /// Current end of `staging.uploads.meshes` (including disjoint transparent slices from
    /// earlier views sharing the open command encoder).
    pub(super) live_instance_end: usize,
    pub(super) opaque_batches_final: bool,
    pub(super) has_lod_chain: bool,
    pub(super) static_count: usize,
    pub(super) dither_skipped: usize,
    pub(super) toon_row_clamped: u32,
    pub(super) transparent_meshes: Vec<SharedTransparentMesh>,
    /// Material admission fast-path signature from view 0: when view 1..N has no sprite/particle/
    /// trail/post differences and `self.materials.generation()` matches, skip `admit_materials`.
    pub(super) materials_generation: u64,
    pub(super) mesh_only_materials: bool,
    /// Cached `sync_scene_caster_revision` result from view 0 when `opaque_batches_final && !has_lod_chain`.
    pub(super) scene_caster_cache: Option<(u64, bool, bool)>,
    /// Shared effects index caches for `(entities_ptr, entities_len, exclude_view_textures)` within a frame.
    pub(super) effects_key: Option<(usize, usize, bool)>,
    pub(super) hidden_emitter_indices: Vec<usize>,
    pub(super) effect_surface_indices: Vec<usize>,
    /// Same-frame identical-view particle/sprite material fast-path (e.g. multi-view identical cameras).
    pub(super) same_view_xy_key: Option<SameViewXyKey>,
    pub(super) same_view_particle_is_xy: bool,
    pub(super) same_view_xy_draws: Vec<CachedParticleBatchDraw>,
    pub(super) same_view_xy_materials: Vec<usize>,
    pub(super) same_view_transparent_materials: Vec<Option<usize>>,
    pub(super) same_view_sprite_materials: Vec<MaterialKey>,
    pub(super) same_view_sprite_material_slots: Vec<usize>,
    pub(super) same_view_materials_generation: u64,
    pub(super) same_view_sprite_count: u32,
    pub(super) same_view_sprite_batch_count: u32,
    pub(super) same_view_particle_counts: (usize, usize, u32, usize),
    #[cfg(test)]
    pub(super) mesh_prep_hits: u64,
    #[cfg(test)]
    pub(super) mesh_prep_builds: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct SameViewXyKey {
    pub(super) entities_ptr: usize,
    pub(super) entities_len: usize,
    pub(super) exclude_view_textures: bool,
    pub(super) particles_ptr: usize,
    pub(super) particles_len: usize,
    pub(super) view_projection_bits: [u32; 16],
    pub(super) camera_bits: [u32; 11],
    pub(super) aspect_bits: u32,
}

impl FramePrep {
    pub(super) fn clear(&mut self) {
        self.mesh_key = None;
        self.opaque_instance_end = 0;
        self.opaque_batch_end = 0;
        self.opaque_bounds_end = 0;
        self.live_instance_end = 0;
        self.opaque_batches_final = false;
        self.has_lod_chain = false;
        self.static_count = 0;
        self.dither_skipped = 0;
        self.toon_row_clamped = 0;
        self.transparent_meshes.clear();
        if self.transparent_meshes.capacity() * std::mem::size_of::<SharedTransparentMesh>()
            > staging::PER_BUFFER_LIMIT
        {
            self.transparent_meshes = Vec::new();
        }
        self.materials_generation = 0;
        self.mesh_only_materials = false;
        self.scene_caster_cache = None;
        self.effects_key = None;
        self.hidden_emitter_indices.clear();
        self.effect_surface_indices.clear();
        self.same_view_xy_key = None;
        self.same_view_particle_is_xy = false;
        self.same_view_xy_draws.clear();
        self.same_view_xy_materials.clear();
        self.same_view_transparent_materials.clear();
        self.same_view_sprite_materials.clear();
        self.same_view_sprite_material_slots.clear();
        self.same_view_materials_generation = 0;
        self.same_view_sprite_count = 0;
        self.same_view_sprite_batch_count = 0;
        self.same_view_particle_counts = (0, 0, 0, 0);
    }
}

/// Cached draw descriptor for a static `SpriteBatches2d` draw run already uploaded in `sprite_buffer`.
#[derive(Clone, Copy)]
pub(super) struct CachedSpriteBatchDraw {
    pub(super) texture_batch_idx: Option<u32>,
    pub(super) linear: bool,
    pub(super) additive: bool,
    pub(super) start: u32,
    pub(super) end: u32,
}

/// Cross-frame cache for static `Arc<SpriteBatches2d>` scenes (no entity sprites/tilemaps or XY
/// particles/trails) that skips CPU quad extraction, sorting, staging copy, and `queue.write_buffer`.
#[derive(Default)]
pub(super) struct StaticSpriteBatchCache {
    pub(super) valid: bool,
    pub(super) sprite_batches_revision: u64,
    pub(super) view_projection_bits: [u32; 16],
    pub(super) textures_generation: u64,
    pub(super) sprite_buffer_write_gen: u64,
    pub(super) statistics: sprites::VisibilityStatistics,
    pub(super) sprite_count: u32,
    pub(super) sprite_batch_count: u32,
    pub(super) draws: Vec<CachedSpriteBatchDraw>,
    #[cfg(test)]
    pub(super) hits: u64,
}

/// Exact collision-free per-particle key for cross-frame static CPU particle caching.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct CachedParticleKey {
    pub(super) emitter_idx: u16,
    pub(super) texture_idx: Option<u16>,
    pub(super) serial: u32,
    pub(super) pos_bits: [u32; 3],
    pub(super) size_bits: u32,
    pub(super) rot_bits: u32,
    pub(super) color_bits: [u32; 4],
    pub(super) uv_bits: [u32; 4],
    pub(super) soft_bits: u32,
    pub(super) layer: i32,
    pub(super) flags: u8,
    pub(super) billboard_bits: [u32; 4],
    pub(super) velocity_bits: [u32; 3],
}

impl CachedParticleKey {
    #[inline]
    pub(super) fn pack_flags(
        dimension: engine_features::ParticleDimension,
        blend: engine_features::ParticleBlend,
        has_billboard: bool,
        has_velocity: bool,
    ) -> u8 {
        u8::from(dimension == engine_features::ParticleDimension::Billboard)
            | (u8::from(blend == engine_features::ParticleBlend::Additive) << 1)
            | (u8::from(has_billboard) << 2)
            | (u8::from(has_velocity) << 3)
    }

    #[inline]
    pub(super) fn pack_billboard(b: Option<&engine_model::ParticleBillboard>) -> [u32; 4] {
        match b {
            Some(s) => [
                s.aspect_ratio.to_bits(),
                u32::from(s.velocity_aligned),
                s.stretch_seconds.to_bits(),
                s.max_length.to_bits(),
            ],
            None => [0; 4],
        }
    }

    #[inline]
    pub(super) fn pack_velocity(v: Option<[f32; 3]>) -> [u32; 3] {
        match v {
            Some(vel) => vel.map(f32::to_bits),
            None => [0; 3],
        }
    }

    #[inline]
    pub(super) fn matches(
        &self,
        p: &engine_features::ParticleRenderInstance,
        emitters: &[String],
        textures: &[String],
    ) -> bool {
        if p.mesh.is_some()
            || self.serial != p.serial
            || self.layer != p.layer
            || self.size_bits != p.size.to_bits()
            || self.rot_bits != p.rotation.to_bits()
            || self.soft_bits != p.soft_distance.to_bits()
            || self.pos_bits != p.position.map(f32::to_bits)
            || self.color_bits != p.color.map(f32::to_bits)
            || self.uv_bits != p.uv_rect.map(f32::to_bits)
        {
            return false;
        }
        let flags = Self::pack_flags(
            p.dimension,
            p.blend,
            p.billboard.is_some(),
            p.velocity.is_some(),
        );
        if self.flags != flags {
            return false;
        }
        if p.billboard.is_some()
            && self.billboard_bits != Self::pack_billboard(p.billboard.as_ref())
        {
            return false;
        }
        if p.velocity.is_some() && self.velocity_bits != Self::pack_velocity(p.velocity) {
            return false;
        }
        if emitters.get(self.emitter_idx as usize).map(String::as_str) != Some(p.emitter.as_str()) {
            return false;
        }
        let expected_tex = self
            .texture_idx
            .and_then(|idx| textures.get(idx as usize).map(String::as_str));
        expected_tex == p.texture.as_deref()
    }
}

/// Cached draw run for static XY or billboard particles already uploaded in GPU instance buffers.
/// Stores live index handles (`sample_particle_idx`, `surface_idx`) so animated `SurfaceDefinition`
/// parameters resolve fresh every frame while skipping CPU expansion, sorting, and GPU buffer upload.
#[derive(Clone, Copy)]
pub(super) struct CachedParticleBatchDraw {
    pub(super) sample_particle_idx: u32,
    pub(super) surface_idx: Option<u16>,
    pub(super) additive: bool,
    pub(super) start: u32,
    pub(super) end: u32,
}

/// Cross-frame exact content cache for static CPU particles (XY-only or billboard-only) that
/// skips `particles::fill_frame_with_view`, sorting, staging copy, and `queue.write_buffer`.
#[derive(Default)]
pub(super) struct StaticParticleCache {
    pub(super) valid: bool,
    pub(super) is_xy_only: bool,
    pub(super) view_projection_bits: [u32; 16],
    pub(super) camera_bits: [u32; 11],
    pub(super) aspect_bits: u32,
    pub(super) textures_generation: u64,
    pub(super) buffer_write_gen: u64,
    pub(super) hidden_emitters: Vec<String>,
    pub(super) surface_emitters: Vec<String>,
    pub(super) emitter_names: Vec<String>,
    pub(super) texture_names: Vec<String>,
    pub(super) particles: Vec<CachedParticleKey>,
    pub(super) draws: Vec<CachedParticleBatchDraw>,
    pub(super) scratch_draws: Vec<CachedParticleBatchDraw>,
    pub(super) quad_count: u32,
    pub(super) culled: usize,
    pub(super) frustum_culled: u32,
    pub(super) hidden: usize,
    #[cfg(test)]
    pub(super) hits: u64,
}

/// Exact view/generation key for `StaticParticleCache::matches` / `store`.
#[derive(Clone, Copy)]
pub(super) struct StaticParticleLookup<'a> {
    pub(super) view_projection_bits: [u32; 16],
    pub(super) camera_bits: [u32; 11],
    pub(super) aspect_bits: u32,
    pub(super) textures_generation: u64,
    pub(super) buffer_write_gen: u64,
    pub(super) hidden_emitters: &'a [&'a str],
    pub(super) effect_surfaces: &'a [(&'a str, &'a engine_model::SurfaceDefinition)],
}

impl StaticParticleCache {
    pub(super) fn matches(
        &self,
        particles: &[engine_features::ParticleRenderInstance],
        lookup: &StaticParticleLookup<'_>,
    ) -> bool {
        if !self.valid
            || self.particles.len() != particles.len()
            || self.view_projection_bits != lookup.view_projection_bits
            || self.camera_bits != lookup.camera_bits
            || self.aspect_bits != lookup.aspect_bits
            || self.textures_generation != lookup.textures_generation
            || self.buffer_write_gen != lookup.buffer_write_gen
            || self.hidden_emitters.len() != lookup.hidden_emitters.len()
            || self.surface_emitters.len() != lookup.effect_surfaces.len()
        {
            return false;
        }
        if self
            .hidden_emitters
            .iter()
            .zip(lookup.hidden_emitters.iter())
            .any(|(a, &b)| a.as_str() != b)
        {
            return false;
        }
        if self
            .surface_emitters
            .iter()
            .zip(lookup.effect_surfaces.iter())
            .any(|(a, &(b, _))| a.as_str() != b)
        {
            return false;
        }
        particles
            .iter()
            .zip(self.particles.iter())
            .all(|(p, ck)| ck.matches(p, &self.emitter_names, &self.texture_names))
    }

    pub(super) fn store_from_scratch(
        &mut self,
        is_xy_only: bool,
        particles: &[engine_features::ParticleRenderInstance],
        lookup: &StaticParticleLookup<'_>,
        counts: (u32, usize, u32, usize),
    ) {
        self.valid = true;
        self.is_xy_only = is_xy_only;
        self.view_projection_bits = lookup.view_projection_bits;
        self.camera_bits = lookup.camera_bits;
        self.aspect_bits = lookup.aspect_bits;
        self.textures_generation = lookup.textures_generation;
        self.buffer_write_gen = lookup.buffer_write_gen;
        let sync_strings = |dst: &mut Vec<String>, src: &[&str]| {
            for (i, &s) in src.iter().enumerate() {
                if let Some(existing) = dst.get_mut(i) {
                    if existing.as_str() != s {
                        existing.clear();
                        existing.push_str(s);
                    }
                } else {
                    dst.push(s.to_owned());
                }
            }
            dst.truncate(src.len());
        };
        sync_strings(&mut self.hidden_emitters, lookup.hidden_emitters);
        for (i, &(s, _)) in lookup.effect_surfaces.iter().enumerate() {
            if let Some(existing) = self.surface_emitters.get_mut(i) {
                if existing.as_str() != s {
                    existing.clear();
                    existing.push_str(s);
                }
            } else {
                self.surface_emitters.push(s.to_owned());
            }
        }
        self.surface_emitters.truncate(lookup.effect_surfaces.len());
        let mut emitter_len = 0usize;
        let mut texture_len = 0usize;
        self.particles.clear();
        self.particles.reserve(particles.len());
        let intern = |table: &mut Vec<String>, active_len: &mut usize, s: &str| -> u16 {
            if let Some(pos) = table[..*active_len].iter().position(|e| e == s) {
                pos as u16
            } else {
                let idx = *active_len;
                if let Some(existing) = table.get_mut(idx) {
                    if existing.as_str() != s {
                        existing.clear();
                        existing.push_str(s);
                    }
                } else {
                    table.push(s.to_owned());
                }
                *active_len += 1;
                idx as u16
            }
        };
        for p in particles {
            let emitter_idx = intern(&mut self.emitter_names, &mut emitter_len, &p.emitter);
            let texture_idx = p
                .texture
                .as_deref()
                .map(|t| intern(&mut self.texture_names, &mut texture_len, t));
            self.particles.push(CachedParticleKey {
                emitter_idx,
                texture_idx,
                serial: p.serial,
                pos_bits: p.position.map(f32::to_bits),
                size_bits: p.size.to_bits(),
                rot_bits: p.rotation.to_bits(),
                color_bits: p.color.map(f32::to_bits),
                uv_bits: p.uv_rect.map(f32::to_bits),
                soft_bits: p.soft_distance.to_bits(),
                layer: p.layer,
                flags: CachedParticleKey::pack_flags(
                    p.dimension,
                    p.blend,
                    p.billboard.is_some(),
                    p.velocity.is_some(),
                ),
                billboard_bits: CachedParticleKey::pack_billboard(p.billboard.as_ref()),
                velocity_bits: CachedParticleKey::pack_velocity(p.velocity),
            });
        }
        self.emitter_names.truncate(emitter_len);
        self.texture_names.truncate(texture_len);
        std::mem::swap(&mut self.draws, &mut self.scratch_draws);
        self.scratch_draws.clear();
        self.quad_count = counts.0;
        self.culled = counts.1;
        self.frustum_culled = counts.2;
        self.hidden = counts.3;
    }
}

pub(super) struct BorrowedVecLease<'pool, T: 'static, U> {
    pub(super) pool: &'pool mut Vec<T>,
    pub(super) active: Vec<U>,
}
impl<'pool, T: 'static, U> BorrowedVecLease<'pool, T, U> {
    pub(super) fn new(pool: &'pool mut Vec<T>) -> Self {
        let taken = std::mem::take(pool);
        Self {
            pool,
            active: empty_vec::clear_as(taken),
        }
    }
}
impl<T: 'static, U> std::ops::Deref for BorrowedVecLease<'_, T, U> {
    type Target = Vec<U>;
    fn deref(&self) -> &Self::Target {
        &self.active
    }
}
impl<T: 'static, U> std::ops::DerefMut for BorrowedVecLease<'_, T, U> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.active
    }
}
impl<T: 'static, U> Drop for BorrowedVecLease<'_, T, U> {
    fn drop(&mut self) {
        let active = std::mem::take(&mut self.active);
        *self.pool = empty_vec::clear_as(active);
    }
}

pub(super) struct BorrowedChunkVecLease<'pool, T: 'static, U> {
    pub(super) pool: &'pool mut Vec<Vec<T>>,
    pub(super) active: Vec<Vec<U>>,
}
impl<'pool, T: 'static, U> BorrowedChunkVecLease<'pool, T, U> {
    pub(super) fn new(pool: &'pool mut Vec<Vec<T>>) -> Self {
        let taken = std::mem::take(pool);
        let active = taken.into_iter().map(empty_vec::clear_as).collect();
        Self { pool, active }
    }
}
impl<T: 'static, U> std::ops::Deref for BorrowedChunkVecLease<'_, T, U> {
    type Target = Vec<Vec<U>>;
    fn deref(&self) -> &Self::Target {
        &self.active
    }
}
impl<T: 'static, U> std::ops::DerefMut for BorrowedChunkVecLease<'_, T, U> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.active
    }
}
impl<T: 'static, U> Drop for BorrowedChunkVecLease<'_, T, U> {
    fn drop(&mut self) {
        let active = std::mem::take(&mut self.active);
        *self.pool = active.into_iter().map(empty_vec::clear_as).collect();
    }
}

pub(super) struct ViewScratch {
    pub(super) uploads: staging::Buffers<Instance, sprites::Instance>,
    pub(super) particles: particle_scratch::Pool,
    pub(super) containers: ViewContainers,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_interner_is_bounded_and_keeps_dormant_toon_bytes() {
        let mut interner = MaterialInterner::default();
        let first = MaterialKey::DEFAULT;
        let mut dormant = first;
        dormant.toon_parameters[0] = 7;
        assert!(first == dormant, "a dormant toon block is not identity");

        let id = interner.intern(&first);
        assert_eq!(interner.intern(&first), id);
        assert_eq!(interner.intern(&dormant), id);
        assert_eq!(
            interner.share(&first).toon_parameters,
            first.toon_parameters
        );
        assert_eq!(
            interner.share(&dormant).toon_parameters,
            dormant.toon_parameters
        );

        let held = interner.share(&first);
        interner.recycle(std::mem::size_of::<MaterialKey>());
        assert_eq!(interner.keys.len(), 1);
        assert_eq!(interner.intern(&first), id);
        interner.recycle(std::mem::size_of::<MaterialKey>() - 1);
        assert!(interner.keys.is_empty());
        assert!(interner.ids.is_empty());
        assert!(*held == first);
    }
}
