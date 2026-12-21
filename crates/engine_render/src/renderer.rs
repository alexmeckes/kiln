//! Shared native/WebGPU/WebGL2 scene presentation, independent of game rules.
use crate::{Admission, RenderError, error, platform};
use bytemuck::{Pod, Zeroable};
use engine_core::RenderEntity;
use glam::{Mat4, Vec2, Vec3};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::{Arc, Mutex},
};
use wgpu::util::DeviceExt;
#[path = "renderer_camera.rs"]
mod camera;
#[path = "renderer_camera_snap.rs"]
mod camera_snap;
#[cfg(not(target_arch = "wasm32"))]
#[path = "renderer_capture.rs"]
mod capture;
#[path = "renderer_decal_receivers.rs"]
mod decal_receivers;
#[path = "renderer_decals.rs"]
mod decals;
#[cfg(not(target_arch = "wasm32"))]
pub use capture::{CapturedFrame, MAX_CAPTURE_PIXELS, MAX_CAPTURE_SIDE};
#[cfg(not(target_arch = "wasm32"))]
pub use outline::OutlinePrepass;
#[path = "renderer_bursts.rs"]
mod bursts;
#[path = "renderer_compose.rs"]
mod compose;
#[path = "renderer_debug.rs"]
mod debug;
#[path = "renderer_effect_programs.rs"]
mod effect_programs;
#[path = "renderer_effects.rs"]
mod effects;
#[path = "renderer_gltf.rs"]
mod glb;
#[path = "renderer_gpu_bounds.rs"]
mod gpu_bounds;
#[path = "renderer_gpu_particles.rs"]
mod gpu_particles;
#[path = "renderer_gpu_particles_shader.rs"]
mod gpu_particles_shader;
#[path = "renderer_instance_sets.rs"]
mod instance_sets;
#[path = "renderer_interner.rs"]
mod interner;
use interner::{
    AssetMap, CurvedKind, FastMap, FastSet, MeshId, ProceduralId, ProgramId, TerrainId, TextureId,
    ViewTextureId,
};
#[path = "renderer_lighting.rs"]
mod lighting;
#[path = "renderer_lighting2d.rs"]
mod lighting2d;
#[path = "renderer_local_shadows.rs"]
mod local_shadows;
#[path = "renderer_lut.rs"]
mod lut;
#[path = "renderer_material.rs"]
mod material;
#[path = "renderer_material_cache.rs"]
mod material_cache;
#[path = "renderer_material_gpu.rs"]
mod material_gpu;
#[path = "renderer_morph.rs"]
mod morph;
#[path = "renderer_oit.rs"]
mod oit;
#[path = "renderer_outline.rs"]
mod outline;
#[path = "renderer_particles.rs"]
mod particles;
#[path = "renderer_pixel.rs"]
mod pixel;
#[path = "renderer_pixel_sprites.rs"]
mod pixel_sprites;
#[path = "renderer_post.rs"]
mod post;
#[path = "renderer_presentation_clock.rs"]
mod presentation_clock;
#[path = "renderer_primitives.rs"]
mod primitives;
#[path = "renderer_procedural.rs"]
mod procedural;
#[path = "renderer_program_gpu.rs"]
mod program_gpu;
#[path = "renderer_program_shader.rs"]
mod program_shader;
#[path = "renderer_soft_particles.rs"]
mod soft_particles;
#[path = "renderer_stability.rs"]
mod stability;
#[path = "renderer_status.rs"]
mod status;
#[path = "renderer_toon.rs"]
mod toon;
pub use status::RenderStatus;

/// Content-addressed GPU asset reference sets exchanged between native hosts
/// and `SceneRenderer` without JSON round-tripping.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderAssetRefs {
    #[serde(default)]
    pub instance_tables: BTreeSet<String>,
    pub meshes: BTreeSet<String>,
    #[serde(default)]
    pub programs: BTreeSet<String>,
    pub textures: BTreeSet<String>,
}
#[path = "renderer_diagnostics.rs"]
mod diagnostics;
#[path = "renderer_empty_vec.rs"]
mod empty_vec;
#[path = "renderer_particle_scratch.rs"]
mod particle_scratch;
#[path = "renderer_selection.rs"]
mod selection;
#[path = "renderer_sprites.rs"]
mod sprites;
#[path = "renderer_sprites_gpu.rs"]
mod sprites_gpu;
#[path = "renderer_staging.rs"]
mod staging;
#[path = "renderer_texture.rs"]
mod texture;
#[path = "renderer_texture_gpu.rs"]
mod texture_gpu;
#[path = "renderer_tone.rs"]
mod tone;
#[path = "renderer_trails.rs"]
mod trails;
#[path = "renderer_trails_gpu.rs"]
mod trails_gpu;
use camera::Camera;
#[path = "renderer_environment.rs"]
mod environment;
#[path = "renderer_terrain.rs"]
mod terrain;
#[path = "renderer_transform.rs"]
mod transform;
use transform::entity_matrix;
#[path = "renderer_skin.rs"]
mod skin;
#[path = "renderer_sky.rs"]
mod sky;
#[cfg(not(target_arch = "wasm32"))]
#[path = "renderer_ui_overlay.rs"]
mod ui_overlay;

#[path = "renderer_assets.rs"]
mod assets_ops;
#[path = "renderer_camera_pick.rs"]
mod camera_pick;
use camera_pick::{corners, line, ray_bounds};
#[path = "renderer_pipelines.rs"]
mod pipelines;
#[cfg(not(target_arch = "wasm32"))]
use pipelines::overlay_signature;
use pipelines::{
    GeometryPass, diagnostics_error, geometry_pipeline, geometry_pipeline_kind,
    geometry_pipeline_mode, instance_buffer, line_pipeline, mesh, missing_asset_error,
    missing_uv_error, sha256_matches_hex, skin_binding, texture_not_loaded_error, texture_view,
    unsupported_srgb_accumulation_error,
};
#[path = "renderer_scene_init.rs"]
mod scene_init;
use scene_init::SceneBuilder;
#[path = "renderer_view_pass.rs"]
mod view_pass;
/// CPU-only decoded data. Hosts may create these on background workers; GPU
/// upload and cache publication remain on the renderer's owning thread.
pub struct PreparedMesh {
    bounds: Vec<(Vec3, Vec3)>,
    source_bytes: usize,
    parsed: glb::ImportedAsset,
}
impl PreparedMesh {
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > engine_assets::MAX_GLB_BYTES {
            return Err("Mesh source exceeds limit".into());
        }
        let parsed = glb::parse(bytes)?;
        let bounds = parsed
            .primitives
            .iter()
            .map(|p| skin::bounds(p.vertices.iter().map(|v| Vec3::from_array(v.position))).unwrap())
            .collect();
        Ok(Self {
            source_bytes: bytes.len(),
            parsed,
            bounds,
        })
    }
}
pub struct PreparedTexture {
    image: texture::Image,
    environment: environment::ImageLighting,
}
impl PreparedTexture {
    /// Borrow the decoded sRGB base level for bounded host-side UI painting.
    /// Hosts retaining a copy must account for it in their resource reservation.
    pub fn rgba(&self) -> (u32, u32, &[u8]) {
        let level = &self.image.levels[0];
        (level.width, level.height, &level.rgba)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let image = texture::decode(bytes)?;
        Ok(Self {
            environment: environment::analyze(&image),
            image,
        })
    }
}

#[path = "renderer_upload.rs"]
mod upload;
pub use upload::UploadProgress;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    joints: [u16; 4],
    weights: [f32; 4],
    tangent: [f32; 4],
    uv1: [f32; 2],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Instance {
    model: [[f32; 4]; 4],
    normal: [[f32; 4]; 3],
    color: [f32; 4],
    material: [f32; 4],
}
impl Instance {
    fn with_model(model: Mat4, color: [f32; 3], roughness: f32, metallic: f32) -> Self {
        let (normal, negative_det) = if model.x_axis.w == 0.
            && model.y_axis.w == 0.
            && model.z_axis.w == 0.
            && model.w_axis.w == 1.
        {
            // Fast affine 3x3 cofactor inverse-transpose: avoids a full 4x4 inverse and
            // a redundant second determinant computation on every 3D instance.
            let x = model.x_axis.truncate();
            let y = model.y_axis.truncate();
            let z = model.z_axis.truncate();
            let c0 = y.cross(z);
            let c1 = z.cross(x);
            let c2 = x.cross(y);
            let det = x.dot(c0);
            let inv_det = 1. / det;
            let n0 = c0 * inv_det;
            let n1 = c1 * inv_det;
            let n2 = c2 * inv_det;
            (
                [
                    [n0.x, n0.y, n0.z, 0.],
                    [n1.x, n1.y, n1.z, 0.],
                    [n2.x, n2.y, n2.z, 0.],
                ],
                det < 0.,
            )
        } else {
            let mut n = model.inverse().transpose().to_cols_array_2d();
            n[0][3] = 0.; // Reserved presentation-only LOD dither lane.
            n[1][3] = 0.; // Explicit instance shadow bypass.
            n[2][3] = 0.; // Reserved palette row.
            ([n[0], n[1], n[2]], model.determinant() < 0.)
        };
        Self {
            model: model.to_cols_array_2d(),
            normal,
            color: [color[0], color[1], color[2], 1.0],
            material: [roughness, metallic, 0., if negative_det { 2. } else { 0. }],
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_projection: [[f32; 4]; 4],
    light_projection: [[f32; 4]; 4],
    eye: [f32; 4],
    light_direction: [f32; 4],
    light_color: [f32; 4],
    ambient_exposure: [f32; 4],
    fog_color_density: [f32; 4],
    settings: [f32; 4],
    lights_info: [f32; 4],
    lights: [lighting::LightUniform; lighting::MAX_LIGHTS],
    local_projections: [[[f32; 4]; 4]; local_shadows::MAX_FACES],
    sky_zenith: [f32; 4],
    sky_horizon: [f32; 4],
    sky_ground: [f32; 4],
    light_projection_far: [[f32; 4]; 4],
    /// `(cascades, cascade_blend, atlas_texel_u, atlas_texel_v)`
    shadow_cascade: [f32; 4],
    /// `(hemisphere_ambient, specular_aa, contact_shadow, 0.0)`
    env_fx: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LineVertex {
    position: [f32; 3],
    color: [f32; 3],
}
#[path = "renderer_mesh_lod.rs"]
mod mesh_lod;

struct Mesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    cpu_vertices: Vec<Vertex>,
    morph_targets: Vec<engine_assets::MorphTarget>,
    morph_weights: Vec<f32>,
    node: Option<usize>,
    source_world: Mat4,
    local_bounds: (Vec3, Vec3),
    triangles: Vec<u32>,
    color: [f32; 3],
    roughness: f32,
    metallic: f32,
    color_texture: Option<usize>,
    normal_texture: Option<usize>,
    metallic_roughness_texture: Option<usize>,
    emissive_texture: Option<usize>,
    occlusion_texture: Option<usize>,
    features: material::Values,
    /// glTF material name, the key of a toon material's `parts` mapping.
    material_name: Option<String>,
    has_uv: bool,
    has_uv1: bool,
}
struct Asset {
    nodes: Vec<engine_assets::AssetNode>,
    skins: Vec<engine_assets::AssetSkin>,
    parts: Vec<Mesh>,
    min: Vec3,
    max: Vec3,
    bytes: usize,
    resident_bytes: usize,
    textures: BTreeMap<usize, GpuTexture>,
    texture_bytes: usize,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Geometry {
    Cube,
    Sphere,
    Curved(CurvedKind),
    Asset(MeshId, usize),
    Morphed(MeshId, usize, u32),
    Terrain(TerrainId, usize),
    Procedural(ProceduralId),
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum TextureKey {
    White,
    External(TextureId),
    Embedded(MeshId, usize),
    View(ViewTextureId),
}
struct GpuTexture {
    srgb: wgpu::TextureView,
    linear: wgpu::TextureView,
    sampler: wgpu::Sampler,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct MaterialKey {
    textures: [TextureKey; 5],
    parameters: [u32; 52],
    program: Option<ProgramId>,
    program_parameters: [u32; 64],
    program_textures: [TextureKey; 4],
    program_data: [bool; 4],
    environment_texture: TextureKey,
    lightmap_texture: TextureKey,
    environment_parameters: [u32; 52],
    toon_parameters: [u32; toon::PARAMETER_COUNT],
    toon_palette: TextureKey,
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
struct ResolvedProgram {
    id: ProgramId,
    parameters: [u32; 64],
    textures: [TextureKey; 4],
    data: [bool; 4],
}
impl MaterialKey {
    fn new(textures: [TextureKey; 5], parameters: [u32; 52]) -> Self {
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
}
struct TextureAsset {
    size: [u32; 2],
    maps: GpuTexture,
    environment: environment::ImageLighting,
    sprite_nearest: wgpu::BindGroup,
    sprite_linear: wgpu::BindGroup,
    bytes: usize,
}
struct SkinBinding {
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
}
#[derive(serde::Serialize)]
struct ViewReceipt {
    id: String,
    size: [u32; 2],
    instances: usize,
    mesh_batches: usize,
    lod_culled: usize,
    sprite_visibility: sprites::VisibilityStatistics,
    gpu_particles: Vec<serde_json::Value>,
    sprite_batches: u32,
    post_passes: usize,
}
struct Batch {
    static_instances: Option<wgpu::Buffer>,
    casts_shadow: bool,
    /// Conservative world AABB `(min, max)` for main-camera and shadow frustum culling.
    /// `None` for skinned, morphed, or vertex-deformed batches (never culled).
    world_bounds: Option<(Vec3, Vec3)>,
    skin: Option<usize>,
    material: MaterialKey,
    material_slot: usize,
    blended: bool,
    /// True when the entire batch is single-sided, non-cutout, positive-determinant,
    /// and non-LOD-fading so it can use hardware backface culling + early-Z (`opaque_culled`).
    cull_back: bool,
    geometry: Geometry,
    start: u32,
    end: u32,
}

enum TransparentDraw<'a> {
    Mesh(usize),
    Particles(sprites::QuadBatch<'a>),
    Trail(trails::Batch<'a>),
}

impl TransparentDraw<'_> {
    fn additive(&self) -> bool {
        match self {
            Self::Mesh(_) => false,
            Self::Particles(batch) => batch.additive,
            Self::Trail(batch) => batch.additive,
        }
    }
}

struct ScenePipelines {
    soft_depth: wgpu::RenderPipeline,
    outline_depth: wgpu::RenderPipeline,
    /// The outline prepass with the extra normal target (crease lines).
    outline_normals: wgpu::RenderPipeline,
    opaque: wgpu::RenderPipeline,
    opaque_culled: wgpu::RenderPipeline,
    blend: wgpu::RenderPipeline,
    grid: wgpu::RenderPipeline,
    particles: wgpu::RenderPipeline,
    additive_particles: wgpu::RenderPipeline,
    sprites: wgpu::RenderPipeline,
    additive_sprites: wgpu::RenderPipeline,
    /// `alpha: cutout` pixel sprites: the lit pass and the two outline prepass shapes.
    sprites_cutout: wgpu::RenderPipeline,
    sprites_cutout_outline: wgpu::RenderPipeline,
    sprites_cutout_outline_normals: wgpu::RenderPipeline,
    trails: wgpu::RenderPipeline,
    additive_trails: wgpu::RenderPipeline,
    trails_xy: wgpu::RenderPipeline,
    additive_trails_xy: wgpu::RenderPipeline,
}

#[path = "renderer_ui_views.rs"]
mod ui_views;

type GroupKey = (Geometry, MaterialKey, Option<usize>);
type TransparentPending<'a> = (
    f32,
    (
        Geometry,
        MaterialKey,
        Option<usize>,
        Instance,
        &'a str,
        usize,
    ),
);

fn fill_quad_batches<'a>(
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

fn fill_xy_draws<'a>(
    quads: &[sprites::Quad<'a>],
    chunks: &[trails::Chunk<'a>],
    out: &mut Vec<trails::XyDraw<'a>>,
) {
    trails::fill_xy_draws_merged(quads, chunks, out);
}

#[derive(serde::Serialize)]
struct MeshLodReceipt {
    entity: String,
    asset: Option<String>,
    fade: f32,
}

#[derive(serde::Serialize)]
struct TerrainReceipt {
    entity: String,
    source: String,
    tier: usize,
    blend: f32,
    triangles: u32,
}

/// Single-pass presence summary over a frame's entity slice so absent 3D/2D
/// subsystems skip redundant full-scene scans without altering validation semantics.
#[derive(Clone, Copy, Default)]
struct EntityPresence {
    mesh_lod: bool,
    debug_draw: bool,
    gpu_particles: bool,
    gpu_particle_state: bool,
    procedural_mesh: bool,
    terrain: bool,
    render_pipeline: bool,
    view_texture: bool,
    decal: bool,
    instance_set: bool,
    instance_burst: bool,
    light: bool,
    light2d: bool,
    sprite_or_tilemap: bool,
    environment: bool,
    surface: bool,
    outline: bool,
    toon: bool,
    pixel_snap: bool,
    pixel_sprite: bool,
}
impl EntityPresence {
    fn scan(entities: &[RenderEntity]) -> Self {
        let mut p = Self::default();
        for e in entities {
            p.mesh_lod |= e.mesh_lod.is_some();
            p.debug_draw |= e.debug_draw.is_some();
            p.gpu_particles |= e.gpu_particle_emitter.is_some();
            p.gpu_particle_state |= e.gpu_particle_state.is_some();
            p.procedural_mesh |= e.procedural_mesh.is_some();
            p.terrain |= e.terrain.is_some();
            p.render_pipeline |= e.render_pipeline.is_some();
            p.view_texture |= e.view_texture.is_some();
            p.decal |= e.decal.is_some();
            p.instance_set |= e.instance_set.is_some();
            p.instance_burst |= e.instance_burst.is_some();
            p.light |= e.light.is_some();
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

/// Deduplicates redundant pipeline, bind-group, and buffer binds within one render pass.
#[derive(Default)]
struct BatchPassState {
    program: Option<Option<ProgramId>>,
    cull_back: Option<bool>,
    material_slot: Option<usize>,
    skin: Option<Option<usize>>,
    dynamic_instances_bound: bool,
    geometry: Option<Geometry>,
}

type SpriteMaterialCacheKey = (
    Option<usize>,
    Option<TextureId>,
    Option<TextureId>,
    sprites::SpriteReceiverMaterial,
);

#[derive(Clone, Copy)]
struct GroupSpan {
    head: u32,
    tail: u32,
    len: u32,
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
#[derive(Default)]
struct GroupListPool {
    instances: Vec<Instance>,
    next: Vec<u32>,
    spans: Vec<GroupSpan>,
}

impl GroupListPool {
    fn total_len(&self) -> usize {
        self.instances.len()
    }

    fn push(&mut self, slot: usize, instance: Instance) {
        if slot >= self.spans.len() {
            self.spans.resize(slot + 1, GroupSpan::EMPTY);
        }
        let idx = self.instances.len() as u32;
        self.instances.push(instance);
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

    fn extend_into(&self, slot: usize, out: &mut Vec<Instance>) {
        let Some(&span) = self.spans.get(slot) else {
            return;
        };
        if span.len == 0 {
            return;
        }
        if span.tail - span.head + 1 == span.len {
            out.extend_from_slice(&self.instances[span.head as usize..=span.tail as usize]);
        } else {
            out.reserve(span.len as usize);
            let mut cur = span.head;
            while cur != u32::MAX {
                out.push(self.instances[cur as usize]);
                cur = self.next[cur as usize];
            }
        }
    }

    fn recycle(&mut self, limit_bytes: usize) {
        self.instances.clear();
        if self.instances.capacity() * std::mem::size_of::<Instance>() > limit_bytes {
            self.instances = Vec::new();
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

#[derive(Default)]
struct ViewContainers {
    group_map: FastMap<GroupKey, usize>,
    group_keys: Vec<GroupKey>,
    group_lists: GroupListPool,
    group_order: Vec<usize>,
    opaque_order: Vec<usize>,
    batches: Vec<Batch>,
    sprite_materials: Vec<MaterialKey>,
    sprite_material_used: Vec<bool>,
    sprite_material_slots: Vec<usize>,
    sprite_material_cache: FastMap<SpriteMaterialCacheKey, usize>,
    xy_materials: Vec<usize>,
    cutout_materials: Vec<usize>,
    transparent_materials: Vec<Option<usize>>,
    material_keys: FastSet<MaterialKey>,
    post_materials: Vec<MaterialKey>,
    post_material_slots: Vec<usize>,
    lines: Vec<LineVertex>,
    gpu_visible: Vec<&'static str>,
    hidden_emitters: Vec<&'static str>,
    effect_surfaces: Vec<(&'static str, &'static engine_model::SurfaceDefinition)>,
    xy_draws: Vec<trails::XyDraw<'static>>,
    cutout_batches: Vec<sprites::QuadBatch<'static>>,
    sprite_quads: Vec<sprites::Quad<'static>>,
    sprite_batch_chunks: Vec<Vec<sprites::Quad<'static>>>,
    sprite_sort_keys: Vec<sprites::QuadSortKey>,
    transparent_sort_order: Vec<u32>,
    transparent: Vec<TransparentPending<'static>>,
    transparent_order: Vec<particles::TransparentEntry<'static>>,
    transparent_draws: Vec<TransparentDraw<'static>>,
    mesh_particles: Vec<RenderEntity>,
    instance_world_bounds: Vec<(Vec3, Vec3)>,
    decal_source: Vec<[Vec3; 3]>,
    lighting2d_scratch: Option<Box<lighting2d::Uniforms>>,
    trail_scratch: trails::Scratch,
    trail_chunks: Vec<trails::Chunk<'static>>,
}

impl ViewContainers {
    fn recycle(&mut self) {
        self.group_map.clear();
        self.group_keys.clear();
        self.group_lists.recycle(staging::PER_BUFFER_LIMIT);
        self.group_order.clear();
        self.opaque_order.clear();
        if self.opaque_order.capacity() * std::mem::size_of::<usize>() > staging::PER_BUFFER_LIMIT {
            self.opaque_order = Vec::new();
        }
        self.batches.clear();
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
        self.instance_world_bounds.clear();
        if self.instance_world_bounds.capacity() * std::mem::size_of::<(Vec3, Vec3)>()
            > staging::PER_BUFFER_LIMIT
        {
            self.instance_world_bounds = Vec::new();
        }
        // Bound oversized retained capacities to the same per-lane limit as CPU staging.
        if self.batches.capacity() * std::mem::size_of::<Batch>() > staging::PER_BUFFER_LIMIT {
            self.batches = Vec::new();
        }
        if self.group_keys.capacity()
            * std::mem::size_of::<(Geometry, MaterialKey, Option<usize>)>()
            > staging::PER_BUFFER_LIMIT
        {
            self.group_keys = Vec::new();
            self.group_map = FastMap::default();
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

struct BorrowedVecLease<'pool, T: 'static, U> {
    pool: &'pool mut Vec<T>,
    active: Vec<U>,
}
impl<'pool, T: 'static, U> BorrowedVecLease<'pool, T, U> {
    fn new(pool: &'pool mut Vec<T>) -> Self {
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

struct BorrowedChunkVecLease<'pool, T: 'static, U> {
    pool: &'pool mut Vec<Vec<T>>,
    active: Vec<Vec<U>>,
}
impl<'pool, T: 'static, U> BorrowedChunkVecLease<'pool, T, U> {
    fn new(pool: &'pool mut Vec<Vec<T>>) -> Self {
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

struct ViewScratch {
    uploads: staging::Buffers<Instance, sprites::Instance>,
    particles: particle_scratch::Pool,
    containers: ViewContainers,
}

/// How the most recent host UI overlay frame reached the GPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UiUploadMode {
    #[default]
    None,
    Skipped,
    Partial,
    Full,
}

/// Zero-allocation snapshot of per-frame renderer telemetry for host HUDs and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct RenderFrameStats {
    pub sprite_quads: u32,
    pub culled_sprites: usize,
    pub sprite_batches: u32,
    pub ui_upload_mode: UiUploadMode,
    pub ui_upload_bytes: usize,
    pub ui_overlay_uploads: u64,
    pub present_mode: &'static str,
    pub backend: &'static str,
}

fn backend_label(backend: wgpu::Backend) -> &'static str {
    match backend {
        wgpu::Backend::Vulkan => "Vulkan",
        wgpu::Backend::Metal => "Metal",
        wgpu::Backend::Dx12 => "Dx12",
        wgpu::Backend::Gl => "Gl",
        wgpu::Backend::BrowserWebGpu => "BrowserWebGpu",
        wgpu::Backend::Noop => "Noop",
    }
}

fn present_mode_name(mode: wgpu::PresentMode) -> &'static str {
    match mode {
        wgpu::PresentMode::Fifo => "fifo",
        wgpu::PresentMode::FifoRelaxed => "fifo_relaxed",
        wgpu::PresentMode::Mailbox => "mailbox",
        wgpu::PresentMode::Immediate => "immediate",
        wgpu::PresentMode::AutoVsync => "auto_vsync",
        wgpu::PresentMode::AutoNoVsync => "auto_no_vsync",
    }
}

fn camera_bits(camera: &Camera) -> [u32; 11] {
    [
        camera.target.x.to_bits(),
        camera.target.y.to_bits(),
        camera.target.z.to_bits(),
        camera.yaw.to_bits(),
        camera.pitch.to_bits(),
        camera.distance.to_bits(),
        camera.ortho_height.to_bits(),
        camera.fov_y.to_bits(),
        camera.near.to_bits(),
        camera.far.to_bits(),
        u32::from(camera.perspective) | (u32::from(camera.flat_2d) << 1),
    ]
}

pub struct SceneRenderer {
    ui_views: ui_views::Views,
    ui_view_surfaces: Vec<engine_features::UiViewSurface>,
    #[cfg(test)]
    ui_view_updates: u64,
    pending_upload: Option<upload::PendingUpload>,
    #[cfg(target_arch = "wasm32")]
    canvas: web_sys::HtmlCanvasElement,
    #[cfg(not(target_arch = "wasm32"))]
    logical_size: [f32; 2],
    #[cfg(not(target_arch = "wasm32"))]
    ui_overlay: ui_overlay::Overlay,
    #[cfg(not(target_arch = "wasm32"))]
    ui_overlay_signature: Option<(u32, u32, u64, u64)>,
    #[cfg(not(target_arch = "wasm32"))]
    ui_overlay_uploads: u64,
    #[cfg(not(target_arch = "wasm32"))]
    last_ui_upload_mode: UiUploadMode,
    #[cfg(not(target_arch = "wasm32"))]
    last_ui_upload_bytes: usize,
    #[cfg(not(target_arch = "wasm32"))]
    supported_present_modes: Vec<wgpu::PresentMode>,
    backend_name: &'static str,
    adapter_kind: &'static str,
    surface: Option<wgpu::Surface<'static>>,
    #[cfg(not(target_arch = "wasm32"))]
    offscreen_output: Option<wgpu::TextureView>,
    #[cfg(not(target_arch = "wasm32"))]
    offscreen_ready: bool,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    scene_ldr: ScenePipelines,
    scene_hdr: Option<ScenePipelines>,
    /// The `Rgba8UnormSrgb` set, compiled when a configuration first needs it
    /// (`ensure_srgb_pipelines`) and counted in `pipeline_prepares`.
    scene_srgb: Option<ScenePipelines>,
    scene_builder: SceneBuilder,
    oit: Option<oit::Pipelines>,
    shadow_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    debug_depth_pipeline: wgpu::RenderPipeline,
    particle_buffer: wgpu::Buffer,
    particle_capacity: usize,
    particle_count: usize,
    effects_receipts: [usize; 3],
    decal_receiver_visits: usize,
    particle_culled: usize,
    particle_hidden: usize,
    particle_batch_count: usize,
    trail_buffer: wgpu::Buffer,
    trail_capacity: usize,
    trail_statistics: trails::Statistics,
    trail_vertex_count: usize,
    trail_batch_count: usize,
    white_sprite: wgpu::BindGroup,
    lighting2d_buffer: wgpu::Buffer,
    lighting2d_counts: [usize; 3],
    lighting2d_uploaded: Option<Box<lighting2d::Uniforms>>,
    #[cfg(test)]
    lighting2d_uploads: u64,
    sprite_buffer: wgpu::Buffer,
    sprite_capacity: usize,
    sprite_count: u32,
    sprite_batch_count: u32,
    sprite_visibility: sprites::VisibilityStatistics,
    sprite_batches: Arc<engine_model::SpriteBatches2d>,
    empty_sprite_batches: Arc<engine_model::SpriteBatches2d>,
    interpolated_sprite_batches: Arc<engine_model::SpriteBatches2d>,
    validated_sprite_batch_pair: Option<(
        Arc<engine_model::SpriteBatches2d>,
        Arc<engine_model::SpriteBatches2d>,
    )>,
    post_passes: post::Passes,
    render_cache: Rc<RefCell<post::Cache>>,
    hdr_supported: bool,
    view_formats_supported: bool,
    active_hdr: bool,
    active_accumulation: post::Accumulation,
    /// The LUT grade of the draw in progress, resolved once from its configuration.
    grade: Option<lut::Grade>,
    active_view_size: [u32; 2],
    drawing_views: bool,
    post_pass_count: usize,
    outline_frame: outline::Frame,
    outline_pass_count: usize,
    /// The edge-test parameters of the last drawn view (the primary view draws last),
    /// for the native prepass capture.
    outline_params: Option<outline::Params>,
    /// Whether the last draw's primary camera was orthographic (the pixel receipt's
    /// `ortho_height` exists only then).
    pixel_ortho: bool,
    view_receipts: Vec<ViewReceipt>,
    presentation_time: f32,
    camera_buffer: wgpu::Buffer,
    camera_layout: wgpu::BindGroupLayout,
    camera_group: wgpu::BindGroup,
    shadow_group: wgpu::BindGroup,
    /// A 1x1 depth texture cleared to 1.0 until the first frame that needs the
    /// real directional map or local atlas (`stability::ensure_shadow_targets`).
    shadow_depth: wgpu::TextureView,
    local_shadow_depth: wgpu::TextureView,
    /// True until the current shadow depth texture has been cleared to 1.0 with no casters.
    shadow_depth_dirty: bool,
    local_shadow_depth_dirty: bool,
    /// Persistent per-face uniform buffers and bind groups for local shadow atlas faces.
    local_shadow_uniforms: Vec<(wgpu::Buffer, wgpu::BindGroup)>,
    /// Persistent uniform buffer & bind group for directional shadow cascade 1 (far), allocated lazily when `cascades == 2`.
    far_shadow_uniforms: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    shadow_sampler: wgpu::Sampler,
    shadow_alloc: stability::ShadowAlloc,
    /// The authored shadow box of the draw in progress; None is today's refit.
    shadow_settings: Option<engine_model::ShadowSettings>,
    snap_receipt: stability::SnapReceipt,
    pixel_sprite_receipt: pixel_sprites::Receipt,
    dither_skipped: usize,
    local_shadow_faces: usize,
    main_culled_draws: u32,
    main_culled_instances: u32,
    sprite_culled_quads: u32,
    culled_decals: u32,
    culled_trails: u32,
    culled_particles: u32,
    opaque_front_to_back_draws: u32,
    shadow_culled_draws: u32,
    shadow_culled_instances: u32,
    local_shadow_culled_draws: u32,
    local_shadow_culled_instances: u32,
    anisotropy_clamp: u16,
    mesh_instance_count: usize,
    mesh_batch_count: usize,
    lod_culled: usize,
    mesh_lod_receipts: Vec<MeshLodReceipt>,
    skin_layout: wgpu::BindGroupLayout,
    identity_skin: SkinBinding,
    skin_pool: Vec<SkinBinding>,
    skin_draws: usize,
    /// Toon materials this frame whose authored row + offset lay past the atlas.
    toon_row_clamped: std::cell::Cell<u32>,
    skin_vertices: usize,
    texture_layout: wgpu::BindGroupLayout,
    soft_layout: wgpu::BindGroupLayout,
    white_texture: GpuTexture,
    environment_sampler: wgpu::Sampler,
    view_texture_sampler: wgpu::Sampler,
    environment_receipts: diagnostics::EnvironmentDraws,
    material_layout: wgpu::BindGroupLayout,
    shadow_layout: wgpu::BindGroupLayout,
    programs: Rc<RefCell<program_gpu::Cache>>,
    materials: material_cache::MaterialTable,
    retired_materials: material_cache::RetiredPool,
    surface_cache: FastMap<usize, ResolvedProgram>,
    cpu_staging: staging::Pool<Instance, sprites::Instance>,
    particle_scratch: particle_scratch::Pool,
    view_containers: ViewContainers,
    material_binding_creations: u64,
    material_binding_reuses: u64,
    material_uniform_upload_bytes: u64,
    copied_view_entities: u64,
    textures: AssetMap<TextureId, TextureAsset>,
    view_textures: Vec<(String, GpuTexture)>,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    instance_tables: BTreeMap<String, engine_model::instances::InstanceTable>,
    instance_sets: BTreeMap<String, instance_sets::CachedSet>,
    instance_set_receipts: Vec<serde_json::Value>,
    burst_receipts: Vec<serde_json::Value>,
    presentation_tick: u64,
    presentation_fraction: f32,
    burst_scale: f32,
    instance_set_uploads: u64,
    line_buffer: wgpu::Buffer,
    cube: Mesh,
    sphere: Mesh,
    curved: [Mesh; 3],
    assets: AssetMap<MeshId, Asset>,
    terrain_meshes: AssetMap<TerrainId, Vec<Mesh>>,
    procedural_meshes: AssetMap<ProceduralId, Mesh>,
    gpu_particles_supported: bool,
    gpu_particles: Rc<RefCell<gpu_particles::State>>,
    gpu_particle_receipts: Vec<serde_json::Value>,
    gpu_particles_population: String,
    terrain_active: BTreeSet<String>,
    terrain_receipts: Vec<TerrainReceipt>,
    morph_pool: Vec<(usize, wgpu::Buffer)>,
    morph_uploads: usize,
    morph_vertices: usize,
    camera: Camera,
    camera_revision: u64,
    last_camera_bits: [u32; 11],
    snapping_primary: bool,
    render_camera: Camera,
    view_projection: Mat4,
    capabilities: serde_json::Value,
    selected: String,
    fault: Arc<Mutex<Option<String>>>,
    lost: status::LostSlot,
    /// Render pipelines created after the renderer was; lazily created
    /// presentation pipelines (toon, outline) count themselves here.
    pipeline_prepares: u32,
    frame_count: u32,
    light_count: usize,
    max_dimension: u32,
    shadow_size: u32,
    grid: bool,
    gizmos: bool,
    clear_color: [f32; 3],
    shadows: bool,
    light_direction: Vec3,
    light_color: Vec3,
    ambient: Vec3,
    exposure: f32,
    fog_color: Vec3,
    fog_density: f32,
    fog_height_falloff: f32,
    fog_base_height: f32,
    fog_sun_scatter: f32,
    fog_start_distance: f32,
    ibl_specular: f32,
    hemisphere_ambient: f32,
    specular_aa: f32,
    contact_shadow: f32,
    sky_settings: engine_model::SkySettings,
    sky_pass: sky::Sky,
}

impl SceneRenderer {
    fn logical_viewport(&self) -> [f32; 2] {
        #[cfg(target_arch = "wasm32")]
        {
            [
                self.canvas.client_width().max(1) as f32,
                self.canvas.client_height().max(1) as f32,
            ]
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.logical_size
        }
    }

    /// Set logical UI units separately from physical surface pixels (HiDPI).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_logical_size(&mut self, size: [f32; 2]) -> Result<(), RenderError> {
        if size.iter().any(|value| !value.is_finite() || *value <= 0.) {
            return Err(error(
                "Logical viewport dimensions must be finite and positive",
            ));
        }
        self.logical_size = size;
        Ok(())
    }

    /// Select a surface present mode from `supported`, falling back gracefully to `Fifo`.
    /// `None` represents `"auto"`, preferring `Mailbox` when available and otherwise `Fifo`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn select_present_mode(
        requested: Option<wgpu::PresentMode>,
        supported: &[wgpu::PresentMode],
    ) -> wgpu::PresentMode {
        if let Some(mode) = requested {
            if supported.contains(&mode) {
                return mode;
            }
        } else if supported.contains(&wgpu::PresentMode::Mailbox) {
            return wgpu::PresentMode::Mailbox;
        }
        if supported.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            supported
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo)
        }
    }

    /// The currently configured surface present mode.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.config.present_mode
    }

    /// Surface present modes reported by the adapter when the surface was created.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn supported_present_modes(&self) -> &[wgpu::PresentMode] {
        &self.supported_present_modes
    }

    /// Desired swapchain frame latency for `mode`: `1` for low-latency non-vsync/triple-buffered
    /// modes (`Mailbox`, `Immediate`, `AutoNoVsync`) and `2` for vsync-paced modes (`Fifo`,
    /// `FifoRelaxed`, `AutoVsync`).
    pub fn desired_frame_latency_for_present_mode(mode: wgpu::PresentMode) -> u32 {
        match mode {
            wgpu::PresentMode::Mailbox
            | wgpu::PresentMode::Immediate
            | wgpu::PresentMode::AutoNoVsync => 1,
            wgpu::PresentMode::Fifo
            | wgpu::PresentMode::FifoRelaxed
            | wgpu::PresentMode::AutoVsync => 2,
        }
    }

    /// Configure the surface present mode (`None` = auto: Mailbox if supported, else Fifo),
    /// falling back to `Fifo` if the requested mode is unsupported. Reconfigures the surface
    /// immediately only when the active mode or desired frame latency changes.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_present_mode(&mut self, requested: Option<wgpu::PresentMode>) -> wgpu::PresentMode {
        let chosen = Self::select_present_mode(requested, &self.supported_present_modes);
        let latency = Self::desired_frame_latency_for_present_mode(chosen);
        if self.config.present_mode != chosen
            || self.config.desired_maximum_frame_latency != latency
        {
            self.config.present_mode = chosen;
            self.config.desired_maximum_frame_latency = latency;
            if let Some(surface) = &self.surface {
                surface.configure(&self.device, &self.config);
            }
        }
        chosen
    }

    /// Number of host UI overlay GPU uploads performed by this renderer instance.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn ui_overlay_uploads(&self) -> u64 {
        self.ui_overlay_uploads
    }

    /// Shadow-casting draws culled by directional cascade frustum culling on the last primary frame.
    pub fn shadow_culled_draws(&self) -> u32 {
        self.shadow_culled_draws
    }

    /// 3D draws culled by main-camera frustum culling on the last primary frame.
    pub fn main_culled_draws(&self) -> u32 {
        self.main_culled_draws
    }

    /// 2D sprite & tilemap quads culled by viewport frustum culling on the last primary frame.
    pub fn sprite_culled_quads(&self) -> u32 {
        self.sprite_culled_quads
    }

    /// 3D decals culled by viewport frustum culling on the last primary frame.
    pub fn culled_decals(&self) -> u32 {
        self.culled_decals
    }

    /// Trail strips culled by viewport frustum culling on the last primary frame.
    pub fn culled_trails(&self) -> u32 {
        self.culled_trails
    }

    /// Particle instances culled by viewport frustum culling on the last primary frame.
    pub fn culled_particles(&self) -> u32 {
        self.culled_particles
    }

    /// 3D instances culled by main-camera frustum culling on the last primary frame.
    pub fn main_culled_instances(&self) -> u32 {
        self.main_culled_instances
    }

    /// Opaque 3D batches drawn in front-to-back Early-Z order on the last primary frame.
    pub fn opaque_front_to_back_draws(&self) -> u32 {
        self.opaque_front_to_back_draws
    }

    /// Shadow-casting instances culled by directional cascade frustum culling on the last primary frame.
    pub fn shadow_culled_instances(&self) -> u32 {
        self.shadow_culled_instances
    }

    /// Shadow-casting draws culled by 12-face local shadow atlas perspective frustum culling on the last primary frame.
    pub fn local_shadow_culled_draws(&self) -> u32 {
        self.local_shadow_culled_draws
    }

    /// Shadow-casting instances culled by 12-face local shadow atlas perspective frustum culling on the last primary frame.
    pub fn local_shadow_culled_instances(&self) -> u32 {
        self.local_shadow_culled_instances
    }

    /// Zero-allocation snapshot of the latest frame's sprite/UI/backend statistics.
    pub fn frame_stats(&self) -> RenderFrameStats {
        #[cfg(not(target_arch = "wasm32"))]
        let (ui_upload_mode, ui_upload_bytes, ui_overlay_uploads) = (
            self.last_ui_upload_mode,
            self.last_ui_upload_bytes,
            self.ui_overlay_uploads,
        );
        #[cfg(target_arch = "wasm32")]
        let (ui_upload_mode, ui_upload_bytes, ui_overlay_uploads) = (UiUploadMode::None, 0, 0);
        RenderFrameStats {
            sprite_quads: self.sprite_count,
            culled_sprites: self.sprite_culled_quads as usize,
            sprite_batches: self.sprite_batch_count,
            ui_upload_mode,
            ui_upload_bytes,
            ui_overlay_uploads,
            present_mode: present_mode_name(self.config.present_mode),
            backend: self.backend_name,
        }
    }

    /// Monotonic revision counter that increments only when `camera_json()`'s state changes.
    pub fn camera_revision(&self) -> u64 {
        self.camera_revision
    }

    /// Upload straight-alpha, sRGB RGBA8 UI pixels. UI remains host-owned presentation.
    /// Identical consecutive buffers skip the GPU texture upload.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_ui_overlay(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(), RenderError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        let signature = (width > 0 && height > 0 && expected == Some(rgba.len()))
            .then(|| overlay_signature(width, height, rgba));
        if signature.is_some() && self.ui_overlay_signature == signature {
            self.last_ui_upload_mode = UiUploadMode::Skipped;
            self.last_ui_upload_bytes = 0;
            return Ok(());
        }
        self.ui_overlay
            .upload(&self.device, &self.queue, [width, height], rgba)?;
        self.ui_overlay_signature = signature;
        self.ui_overlay_uploads = self.ui_overlay_uploads.saturating_add(1);
        self.last_ui_upload_mode = UiUploadMode::Full;
        self.last_ui_upload_bytes = rgba.len();
        Ok(())
    }

    /// Replace a rectangle of the uploaded overlay texture (straight-alpha sRGB RGBA8). Rejected
    /// before any device call when the region is not inside the texture.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_ui_overlay_region(
        &mut self,
        origin: [u32; 2],
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<(), RenderError> {
        self.ui_overlay
            .upload_region(&self.queue, origin, size, rgba)?;
        self.ui_overlay_signature = None;
        self.ui_overlay_uploads = self.ui_overlay_uploads.saturating_add(1);
        self.last_ui_upload_mode = UiUploadMode::Partial;
        self.last_ui_upload_bytes = rgba.len();
        Ok(())
    }

    /// Record that the host skipped uploading an unchanged overlay frame.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn mark_ui_overlay_skipped(&mut self) {
        self.last_ui_upload_mode = UiUploadMode::Skipped;
        self.last_ui_upload_bytes = 0;
    }

    /// Draw the overlay texture with its top-left at `origin_px` (surface pixels) and every
    /// texel as a `scale` x `scale` block, clipped to the surface. Kept until the overlay is cleared.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_ui_overlay_placement(&mut self, origin_px: [u32; 2], scale: u32) {
        self.ui_overlay.set_placement(origin_px, scale);
    }

    #[cfg(not(target_arch = "wasm32"))]
    /// Device-only sampling policy. Hosts select nearest for bitmap-containing
    /// frames; the default remains linear for legacy vector/text UI.
    pub fn set_ui_overlay_nearest(&mut self, nearest: bool) {
        self.ui_overlay.set_nearest(nearest);
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn clear_ui_overlay(&mut self) {
        self.ui_overlay.clear();
        self.ui_overlay_signature = None;
        self.last_ui_upload_mode = UiUploadMode::None;
        self.last_ui_upload_bytes = 0;
    }

    /// Whether this renderer initialized on a `"hardware"` or `"software"` wgpu adapter.
    pub fn adapter_kind(&self) -> &'static str {
        self.adapter_kind
    }

    pub fn capabilities_json(&self) -> String {
        const _: () = assert!(engine_model::MAX_DEBUG_SEGMENTS == 4096);
        const _: () = assert!(engine_model::DEBUG_CIRCLE_SEGMENTS == 32);
        const _: () = assert!(skin::MAX_SKIN_BINDINGS == 512);
        const _: () = assert!(skin::MAX_DEFORMED_VERTICES == 2_000_000);
        const _: () = assert!(local_shadows::MAX_FACES == 12);
        const _: () = assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_MESHES == 128);
        const _: () = assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_VERTICES == 65_536);
        const _: () = assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_INDICES == 196_608);
        const _: () =
            assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_SCENE_VERTICES == 262_144);
        const _: () =
            assert!(engine_core::procedural_geometry::MAX_PROCEDURAL_SCENE_INDICES == 786_432);
        const _: () = assert!(engine_model::MAX_TERRAINS == 16);
        const _: () = assert!(engine_model::MAX_TERRAIN_SAMPLES == 65_536);
        const _: () = assert!(lighting::MAX_LIGHTS == 16);
        const _: () = assert!(engine_features::MAX_WORLD_PARTICLES == 8192);
        const _: () = assert!(trails::MAX_EMITTERS == 32);
        const _: () = assert!(trails::MAX_POINTS_PER_EMITTER == 128);
        const _: () = assert!(trails::MAX_POINTS == 4096);
        const _: () = assert!(trails::MAX_VERTICES == 24_384);
        const _: () = assert!(engine_model::MAX_LIGHTS2D == 32);
        const _: () = assert!(engine_model::MAX_OCCLUDERS2D == 32);
        const _: () = assert!(engine_model::MAX_OCCLUDER_EDGES2D == 128);
        const _: () = assert!(outline::MAX_OWNERS == 512);
        const _: () = assert!(engine_model::MAX_2D_QUADS == 65_536);
        const _: () = assert!(
            engine_model::MAX_2D_QUADS + engine_features::MAX_WORLD_PARTICLES as usize == 73_728
        );
        const _: () = assert!(post::MAX_TARGET_BYTES == 268_435_456);
        const _: () = assert!(program_gpu::MAX_PROGRAMS == 32);
        const _: () = assert!(program_gpu::MAX_PROGRAM_BYTES == 524_288);
        #[cfg(not(target_arch = "wasm32"))]
        const _: () = assert!(MAX_CAPTURE_SIDE == 2048 && MAX_CAPTURE_PIXELS == 4_194_304);

        const CAPABILITIES_STATIC_JSON: &str = r#"{
            "debug_draw":{"component":"engine.debug_draw@1","max_segments":4096,"circle_segments":32,"lifetime":"explicit replacement/clear/destruction","picking":false,"depth_test":true},
            "skinning":{"gpu":true,"influences":4,"joints_per_skin":64,"passes":["color","shadow"],"palette":"immutable per-draw uniform buffer","normal_transform":"inverse-transpose of blended skin linear transform, then mesh inverse-transpose","minimum_absolute_blend_determinant":1e-12,"max_palette_bindings":512,"max_deformed_vertices":2000000,"last_draws":0,"last_vertices":0,"picking":"CPU deformed triangles","bounds":"CPU deformed vertices"},
            "morphs":{"max_targets":32,"last_vertices":0,"last_uploads":0,"last_upload_bytes":0,"max_deformed_vertices":2000000,"order":"mesh-local morph before skinning","passes":["color","directional_shadow","local_shadow","bounds","picking"],"upload":"immutable per-actor CPU-deformed vertices"},
            "local_shadows":{"supported":true,"max_faces":12,"active_faces":0,"point_faces":6,"spot_faces":1,"rect_faces":4,"rect_samples":4,"atlas_size":0,"face_size":0,"filter":"four-tap comparison PCF; clamped per-face","caster_alpha":"opaque and mask only"},
            "environment_lighting":{"draws":null,"max_probes":8,"diffuse":"nine image-derived SH coefficients","reflection":"16 GGX importance samples with mip filtering","probes":"static sphere selected at owner origin by priority/distance/UUID","lightmaps":"explicit sRGB irradiance replaces diffuse ambient"},
            "effects_expansion":{"decal_input_triangles":0,"receiver_lookup_entity_visits":0,"decal_output_triangles":0,"mesh_particle_triangles":0,"soft_depth":"opaque prepass, view-space metres","decals":"explicit receiver clipping, read-only"},
            "gpu_particles":{"supported":false,"compute":true,"max_emitters":32,"max_particles":65536,"instance_stride":48,"max_output_bytes":3145728,"draws":null,"soft_distance_max":100,"transparency":"legacy owner/slot alpha or shared weighted accumulation; additive after resolve","weighted_triangle_limit":4096,"fallback":"none; WebGL2 explicitly unsupported"},
            "procedural_geometry":{"max_meshes":128,"max_vertices_per_mesh":65536,"max_indices_per_mesh":196608,"max_scene_vertices":262144,"max_scene_indices":786432,"cached_content_count":0,"cached_vertices":0,"cached_indices":0,"cached_gpu_buffer_bytes":0,"bounds":"current component vertices; composed world matrices","picking":"current indexed triangles before or after GPU drawing","cache":"transient content-addressed geometry shared across color and shadow passes"},
            "terrain":{"max_owners":16,"max_samples":65536,"cache_sources":0,"draws":null,"materials":"four weighted PBR layers with optional local XZ/triplanar color textures","lod":"edge-preserving distance tiers and opt-in continuous geometric transitions; holes retain full detail"},
            "mesh_lod":{"draws":null,"transition":"complementary 4x4 screen dithering","picking":"dominant resident representation","streaming":"immutable static GLBs; base mesh remains resident"},
            "mesh_batches":{"instances":0,"draw_batches":0,"lod_culled_entities":0,"sharing":"opaque/masked geometry + material + skin palette; transforms and colors instanced","transparent":"stable depth-sorted primitive draws","picking":"stable entity UUID, same selected LOD"},
            "materials":{"shading":["pbr","unlit","toon"],"unlit":"linear base-color factors and decoded color textures plus emission, followed by fog and shared post; ignores 3D lighting","maps":["base_color_srgb","normal_linear","metallic_roughness_linear_gb","emissive_srgb","occlusion_linear_r"],"uv_sets":[0,1],"uv_transforms":"per-map offset + rotation * (UV * scale)","alpha":["opaque","mask","blend"],"transparent_order":"sorted center depth by default; opt-in weighted OIT with additive effects after resolve","normal_basis":"authored tangent or world/UV derivatives","active_bindings":0,"max_bindings":2048,"active_punctual_lights":0,"max_punctual_lights":16},
            "render_work":{"material_binding_creations":0,"material_buffer_creations":0,"material_binding_reuses":0,"material_uniform_upload_bytes":0,"copied_view_entities":0,"scope":"cumulative renderer-local work; excludes driver allocations and simulation"},
            "particles":{"active_count":0,"culled_count":0,"hidden_count":0,"billboard_batch_count":0,"maximum_particles":8192,"billboard_instance_capacity":0,"billboard_instance_buffer_bytes":0,"shared_xy_instance_capacity":0,"shared_xy_instance_buffer_bytes":0,"clock":"fixed simulation tick; drawing, culling and asset loading never advance it","material":"unlit linear RGBA; optional emitter surface fragment program and sRGB atlas; fixed linear clamp, mip zero","blend":"straight alpha or source-alpha additive with destination alpha preserved","xy_order":"shared sprite layer, world Z, emitter UUID, particle serial","billboard_order":"shared blended-mesh camera depth far-to-near, entity UUID, primitive/particle serial","depth":"billboards test opaque depth and never write depth; XY shares 2D overlay composition","limits":"default center sorting or opt-in weighted OIT for intersecting transparency; no particle shadows or picking"},
            "trails":{"strip_count":0,"point_count":0,"visible_strips":0,"hidden_strips":0,"culled_segments":0,"degenerate_segments":0,"split_joins":0,"vertex_count":0,"draw_count":0,"vertex_capacity":0,"vertex_buffer_bytes":0,"maximum_emitters":32,"maximum_points_per_emitter":128,"maximum_points":4096,"maximum_vertices":24384,"soft_distance_max":100,"soft_depth":"billboard-only; shared opaque depth","maximum_particle_emitters":64,"maximum_histories_per_particle_emitter":256,"maximum_points_per_particle_history":64,"geometry":"shared-edge clamped miter, at most twice local half-width; short corners narrow; butt caps","clock":"immutable completed fixed-tick projection; extrusion never samples history","material":"unlit linear RGBA, whole sRGB texture, linear clamp mip zero; alpha or additive","xy_order":"shared sprite layer, world Z, emitter UUID, primitive kind, point serial","billboard_order":"shared mesh/particle depth far-to-near, UUID, primitive kind, point serial","limits":"view-degenerate segments split; intersecting transparency uses center sorting or opt-in weighted OIT; no lights, shadows or picking"},
            "lighting2d":{"maximum_lights":32,"maximum_occluders":32,"maximum_edges":128,"active_lights":0,"active_occluders":0,"active_edges":0,"shadow_algorithm":"hard XY segment visibility or fixed8-tap source-disc visibility","normal_maps":"linear tangent-space atlas; +Y points against increasing V; explicit height","soft_shadow_taps":8,"receiver_contract":"opted-in sprites and tilemaps; linear base color lit, emission unlit","uniform_bytes":0},
            "outlines":{"supported":true,"maximum_owners":512,"active_owners":0,"pass_count":0,"width_internal_pixels":[1,4],"shape":"outward square/Chebyshev dilation; cross/square kernel under pixel.outlines","strength":"outline.strength draws DstColor x strength on linear light instead of the flat color","crease":"outline.crease adds linear light on convex interior edges of one owner (1 - dot(n_p, n_q) > pixel.outlines.normal_threshold); pixel mode with pixel.outlines.enabled only","identity":"exact sorted entity owner and 16-bit instance index; no hashes","source":"opaque/mask 3D geometry; blend styles dormant","instances":"entity, instance and none; burst indices aligned across mesh parts","order":"after opaque before transparency, sprites and post","fog":"outline color is linear unlit; no additional fog","prepass":"RGBA8 packed24 depth plus RGBA8 exact32 identity, plus RGBA8 octahedral normal (RG) when crease lines are active; MRT","outline_prepass":"mrt","extra_target_bytes_per_pixel":0,"style_uniform_bytes_per_view":0,"pipeline_preparation":"eager renderer/program admission; no optional targets/style buffers/passes without eligible source","batching":"outlined automatic batches split by owner; explicit instance tables retain buffers across style edits"},
            "toon_shading":{"supported":true,"bands":[2,8],"palette":"sRGB atlas, integer mip-zero fetch; alpha ignored","row":"clamp(base row + row offset + instance palette row, 0, atlas height - 1)","inline":"linear RGB; row selection ignored","lighting":"Lambert luminance directional + bounded local lights with shadows; ambient hemisphere; no image/specular/lightmap contribution","max_fragment_textures":14,"row_variation":"instance lane; no material batch split or static table upload","parts":"GLB material name -> base row for meshes with an authored material","texture_modes":["none","multiply","row_index"],"row_index":"base-color red byte, integer mip-zero fetch from the undecoded view; replaces row and parts","glint":"Blinn light_scale*lum(sun)*max(N.H,0)^shininess*shadow at or above threshold replaces the ramp colour","dither":"boundary slides by (bayer-0.5)*dither times the band width below (down) or above (up; the top boundary uses below), internal 4x4 Bayer grid; at most one band from the plain step","row_clamped":0,"row_clamped_scope":"last view; one per toon-shaded draw or mesh part whose authored row + offset lies past the atlas; dormant PBR/unlit toon settings, instance-lane and texel rows are not counted"},
            "sprites":{"quad_count":0,"batch_count":0,"maximum_quads":73728,"maximum_sprite_tile_quads":65536,"maximum_particle_quads":8192,"blend":"straight alpha in linear scene accumulation before shared post","atlas_sampling":"clamp to frame, mip zero; nearest or linear","order":"layer, world Z, UUID, tile index","picking":"sprite rectangle, deformed skin triangles or occupied tile; no alpha mask","compositing":"2D layer after 3D transparent content, before bloom/tone/FXAA","visibility":null,"visibility_scope":"last view; sprite/tile cells only; skipped tile cells include empty slots; picking and asset residency are unculled","instance_upload_bytes":0,"instance_buffer_bytes":0},
            "render_targets":{"target_allocations":0,"pipeline_prepares":0,"allocation_bytes":0},
            "material_programs":{"accepted_count":0,"accepted_source_bytes":0,"pending_count":0,"pending_source_bytes":0,"max_programs":32,"max_source_bytes":524288,"parameters":16,"textures":4,"stages":["mesh","shadow","sprite","tilemap","post"],"post_effects":{"max_passes":4,"domain":"post","input":"preceding linear color and original normalized opaque depth; background1","order":"after scene, before bloom/tone/FXAA/UI","targets_per_view":2,"time":"fixed-tick presentation seconds","history":false},"vertex_deformation":{"supported":true,"static_meshes":true,"skinning":false,"morphs":false,"bounds":"enforced_local_radius","picking":"undeformed_geometry"},"immutable_source_sha256":true},
            "camera_snapping":{"field":"engine.render_pipeline@1.resolution.snap_camera","default":false,"projections":["orthographic","2d"],"perspective":"unsupported_projection; unchanged","scope":"primary camera only; camera_json retains unsnapped source; viewport_mapping.camera_snap reports effective offset and step","objects":"unsnapped","compensation":"optional resolution.subpixel_compensation with overscan1..4; fractional internal crop; precision_limit source-camera fallback"},
            "camera_modes":["perspective","orthographic","2d"]
        }"#;
        const CAPABILITIES_RENDER_PIPELINE_JSON: &str = r#"{
            "resolution":null,"resolved_resolution":null,"transparency":null,
            "weighted_transparency_supported":false,"weighted_triangle_limit":4096,"weighted_radiance_limit":64,
            "hdr_requested":null,"hdr_selected":"rgba8unorm","hdr_supported":false,"hdr_active":false,"fallback":null,
            "active_target_bytes":0,"retained_target_bytes":0,"pending_target_bytes":0,
            "max_active_target_bytes":268435456,"max_resident_target_bytes":536870912,"max_secondary_views":4,
            "views":null,"post":null,"bloom_active":false,
            "post_pass_count":0,"composition_pass_count":0,"scene_pass_count":0,"total_pass_count":0,
            "scene_passes":["directional_shadow","local_shadow_atlas","linear_scene_3d_and_2d","editor_overlay"],
            "presentation_time_seconds":0,
            "picking":"primary view geometry; fragment effects do not change picking",
            "view_sampling":"read-only same entities and presentation time; each view submission precedes the next camera upload"
        }"#;

        let mut value = self.capabilities.clone();
        if let Some(base) =
            engine_model::parse_static_json(CAPABILITIES_STATIC_JSON).as_object_mut()
        {
            value
                .as_object_mut()
                .expect("capabilities object")
                .append(base);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut offscreen = engine_model::parse_static_json(
                r#"{"headless":false,"max_side":2048,"max_pixels":4194304,"format":"top-left packed RGBA8 sRGB","shared_native_ui":true,"gpu_wait_seconds":10,"surface_required":false}"#,
            );
            offscreen["headless"] = self.surface.is_none().into();
            value["offscreen_capture"] = offscreen;
        }

        value["skinning"]["last_draws"] = self.skin_draws.into();
        value["skinning"]["last_vertices"] = self.skin_vertices.into();
        value["morphs"]["last_vertices"] = self.morph_vertices.into();
        value["morphs"]["last_uploads"] = self.morph_uploads.into();
        value["morphs"]["last_upload_bytes"] =
            (self.morph_vertices * std::mem::size_of::<Vertex>()).into();
        value["cached_meshes"] = self.assets.len().into();
        value["cached_textures"] = self.textures.len().into();
        value["texture_resident_bytes"] = (self
            .textures
            .values()
            .map(|asset| asset.bytes)
            .sum::<usize>()
            + self
                .assets
                .values()
                .map(|asset| asset.texture_bytes)
                .sum::<usize>())
        .into();
        value["mesh_resident_bytes"] = self
            .assets
            .values()
            .map(|a| a.resident_bytes)
            .sum::<usize>()
            .into();
        value["desired_maximum_frame_latency"] = self.config.desired_maximum_frame_latency.into();
        value["anisotropy_clamp"] = self.anisotropy_clamp.into();
        value["culling"] = serde_json::json!({
            "main_culled_draws": self.main_culled_draws,
            "main_culled_instances": self.main_culled_instances,
            "shadow_culled_draws": self.shadow_culled_draws,
            "shadow_culled_instances": self.shadow_culled_instances,
            "local_shadow_culled_draws": self.local_shadow_culled_draws,
            "local_shadow_culled_instances": self.local_shadow_culled_instances,
            "sprite_culled_quads": self.sprite_culled_quads,
            "decal_culled_draws": self.culled_decals,
            "trail_culled_strips": self.culled_trails,
            "particle_culled_instances": self.culled_particles,
            "opaque_front_to_back": true,
            "opaque_sorted_draws": self.opaque_front_to_back_draws,
        });
        value["shadow_enabled"] = self.shadows.into();
        value["shadow_culled_draws"] = self.shadow_culled_draws.into();
        value["shadows"] = {
            let mut receipt = self.shadow_receipt();
            receipt["shadow_culled_draws"] = self.shadow_culled_draws.into();
            receipt["shadow_culled_instances"] = self.shadow_culled_instances.into();
            receipt["local_shadow_culled_draws"] = self.local_shadow_culled_draws.into();
            receipt["local_shadow_culled_instances"] = self.local_shadow_culled_instances.into();
            receipt
        };
        value["stability"] = {
            let mut receipt = self.snap_receipt.json();
            receipt["dither_fade_skipped"] = self.dither_skipped.into();
            receipt
        };
        value["pixel_sprites"] = self.pixel_sprite_receipt.json();
        value["local_shadows"]["active_faces"] = self.local_shadow_faces.into();
        value["local_shadows"]["atlas_size"] = self.shadow_size.into();
        value["local_shadows"]["face_size"] =
            (self.shadow_size / local_shadows::ATLAS_COLUMNS).into();
        value["environment_lighting"]["draws"] =
            serde_json::to_value(&self.environment_receipts).expect("environment receipts");
        value["effects_expansion"]["decal_input_triangles"] = self.effects_receipts[0].into();
        value["effects_expansion"]["receiver_lookup_entity_visits"] =
            self.decal_receiver_visits.into();
        value["effects_expansion"]["decal_output_triangles"] = self.effects_receipts[1].into();
        value["effects_expansion"]["mesh_particle_triangles"] = self.effects_receipts[2].into();
        value["gpu_particles"]["supported"] = self.gpu_particles_supported.into();
        value["gpu_particles"]["draws"] =
            serde_json::to_value(&self.gpu_particle_receipts).expect("gpu particle receipts");
        value["gpu_particles"]["resources"] = self.gpu_particle_resource_receipts();
        value["procedural_geometry"]["cached_content_count"] = self.procedural_meshes.len().into();
        value["procedural_geometry"]["cached_vertices"] = self
            .procedural_meshes
            .values()
            .map(|mesh| mesh.cpu_vertices.len())
            .sum::<usize>()
            .into();
        value["procedural_geometry"]["cached_indices"] = self
            .procedural_meshes
            .values()
            .map(|mesh| mesh.triangles.len())
            .sum::<usize>()
            .into();
        value["procedural_geometry"]["cached_gpu_buffer_bytes"] = self
            .procedural_meshes
            .values()
            .map(|mesh| {
                mesh.cpu_vertices.len() * std::mem::size_of::<Vertex>()
                    + mesh.triangles.len() * std::mem::size_of::<u32>()
            })
            .sum::<usize>()
            .into();
        value["terrain"]["cache_sources"] = self.terrain_meshes.len().into();
        value["terrain"]["draws"] =
            serde_json::to_value(&self.terrain_receipts).expect("terrain receipts");
        value["mesh_lod"]["draws"] =
            serde_json::to_value(&self.mesh_lod_receipts).expect("mesh lod receipts");
        value["instance_set_uploads"] = self.instance_set_uploads.into();
        #[cfg(not(target_arch = "wasm32"))]
        {
            value["ui_overlay_filter"] = (if self.ui_overlay.nearest() {
                "nearest"
            } else {
                "linear"
            })
            .into();
        }
        value["instance_sets"] =
            serde_json::to_value(&self.instance_set_receipts).expect("instance set receipts");
        value["instance_bursts"] =
            serde_json::to_value(&self.burst_receipts).expect("burst receipts");
        value["mesh_batches"]["instances"] = self.mesh_instance_count.into();
        value["mesh_batches"]["draw_batches"] = self.mesh_batch_count.into();
        value["mesh_batches"]["lod_culled_entities"] = self.lod_culled.into();
        value["materials"]["active_bindings"] = self.materials.len().into();
        value["materials"]["active_punctual_lights"] = self.light_count.into();
        value["cpu_staging"] = self.cpu_staging.receipt();
        value["cpu_particle_scratch"] = self.particle_scratch.receipt();
        value["render_work"]["material_binding_creations"] = self.material_binding_creations.into();
        value["render_work"]["material_buffer_creations"] =
            self.material_binding_creations.saturating_mul(4).into();
        value["render_work"]["material_binding_reuses"] = self.material_binding_reuses.into();
        value["render_work"]["material_uniform_upload_bytes"] =
            self.material_uniform_upload_bytes.into();
        value["render_work"]["copied_view_entities"] = self.copied_view_entities.into();
        value["particles"]["active_count"] = self.particle_count.into();
        value["particles"]["culled_count"] = self.particle_culled.into();
        value["particles"]["hidden_count"] = self.particle_hidden.into();
        value["particles"]["billboard_batch_count"] = self.particle_batch_count.into();
        value["particles"]["billboard_instance_capacity"] = self.particle_capacity.into();
        value["particles"]["billboard_instance_buffer_bytes"] =
            (self.particle_capacity * std::mem::size_of::<sprites::Instance>()).into();
        value["particles"]["shared_xy_instance_capacity"] = self.sprite_capacity.into();
        value["particles"]["shared_xy_instance_buffer_bytes"] =
            (self.sprite_capacity * std::mem::size_of::<sprites::Instance>()).into();
        value["trails"]["strip_count"] = self.trail_statistics.strips.into();
        value["trails"]["point_count"] = self.trail_statistics.points.into();
        value["trails"]["visible_strips"] = self.trail_statistics.visible_strips.into();
        value["trails"]["culled_strips"] = self.trail_statistics.culled_strips.into();
        value["trails"]["hidden_strips"] = self.trail_statistics.hidden_strips.into();
        value["trails"]["culled_segments"] = self.trail_statistics.culled_segments.into();
        value["trails"]["degenerate_segments"] = self.trail_statistics.degenerate_segments.into();
        value["trails"]["split_joins"] = self.trail_statistics.split_joins.into();
        value["trails"]["vertex_count"] = self.trail_vertex_count.into();
        value["trails"]["draw_count"] = self.trail_batch_count.into();
        value["trails"]["vertex_capacity"] = self.trail_capacity.into();
        value["trails"]["vertex_buffer_bytes"] =
            (self.trail_capacity * std::mem::size_of::<trails::Vertex>()).into();
        value["lighting2d"]["active_lights"] = self.lighting2d_counts[0].into();
        value["lighting2d"]["active_occluders"] = self.lighting2d_counts[1].into();
        value["lighting2d"]["active_edges"] = self.lighting2d_counts[2].into();
        value["lighting2d"]["uniform_bytes"] = std::mem::size_of::<lighting2d::Uniforms>().into();
        let outline_normals = {
            let cache = self.render_cache.borrow();
            cache
                .prepared
                .iter()
                .find(|entry| entry.key == cache.active_key)
                .is_some_and(|active| active.key.outline_normals)
        };
        value["outlines"]["active_owners"] = self.outline_frame.count().into();
        value["outlines"]["pass_count"] = self.outline_pass_count.into();
        value["outlines"]["extra_target_bytes_per_pixel"] = (outline::ID_BYTES_PER_PIXEL
            + if outline_normals {
                outline::NORMAL_BYTES_PER_PIXEL
            } else {
                0
            })
        .into();
        value["outlines"]["style_uniform_bytes_per_view"] = outline::STYLE_BYTES.into();
        value["toon_shading"]["row_clamped"] = self.toon_row_clamped.get().into();
        value["sprites"]["quad_count"] = self.sprite_count.into();
        value["sprites"]["batch_count"] = self.sprite_batch_count.into();
        value["sprites"]["visibility"] =
            serde_json::to_value(self.sprite_visibility).expect("sprite visibility");
        value["sprites"]["instance_upload_bytes"] =
            (self.sprite_count as usize * std::mem::size_of::<sprites::Instance>()).into();
        value["sprites"]["instance_buffer_bytes"] =
            (self.sprite_capacity * std::mem::size_of::<sprites::Instance>()).into();
        let cache = self.render_cache.borrow();
        if let Some(active) = cache
            .prepared
            .iter()
            .find(|entry| entry.key == cache.active_key)
        {
            let live = &cache.active_config;
            let hdr_fallback = matches!(live.hdr, engine_model::HdrMode::Auto) && !active.key.hdr;
            let resolved = post::resolved(live, active.key.surface);
            // Without pixel mode: direct single-pass encode when the primary view fills the
            // surface with no secondary views; otherwise blend into the composition target
            // and encode it. Pixel mode: pixel views, compose pass, then `rect` views.
            let composition_passes = if live.pixel.is_some() {
                1 + usize::from(live.views.iter().any(|view| view.pixel_rect.is_some()))
                    + usize::from(live.views.iter().any(|view| view.rect.is_some()))
            } else if live.views.is_empty()
                && resolved.viewport == [0, 0, active.key.surface[0], active.key.surface[1]]
            {
                1
            } else {
                2
            };
            let scene_passes = (active.views.len() + 1) * 4;
            let mut pipeline = engine_model::parse_static_json(CAPABILITIES_RENDER_PIPELINE_JSON);
            pipeline["resolution"] = serde_json::to_value(&live.resolution).expect("resolution");
            pipeline["resolved_resolution"] =
                serde_json::to_value(resolved).expect("resolved resolution");
            pipeline["transparency"] =
                serde_json::to_value(live.transparency).expect("transparency");
            pipeline["weighted_transparency_supported"] = self.hdr_supported.into();
            pipeline["hdr_requested"] = serde_json::to_value(live.hdr).expect("hdr mode");
            pipeline["hdr_selected"] = (if active.key.hdr {
                "rgba16float"
            } else {
                "rgba8unorm"
            })
            .into();
            pipeline["hdr_supported"] = self.hdr_supported.into();
            pipeline["hdr_active"] = active.key.hdr.into();
            pipeline["fallback"] = if hdr_fallback {
                "RGBA16Float render/blend unavailable; linear LDR clamps scene radiance before tone mapping, bloom disabled".into()
            } else {
                serde_json::Value::Null
            };
            pipeline["active_target_bytes"] = active.bytes.into();
            pipeline["retained_target_bytes"] = cache
                .prepared
                .iter()
                .map(|entry| entry.bytes)
                .sum::<u64>()
                .into();
            pipeline["pending_target_bytes"] = cache.pending_bytes.into();
            pipeline["views"] = serde_json::to_value(&self.view_receipts).expect("view receipts");
            pipeline["post"] = serde_json::to_value(&live.post).expect("post settings");
            pipeline["bloom_active"] = (live.post.bloom.enabled && active.key.hdr).into();
            pipeline["post_pass_count"] = self.post_pass_count.into();
            pipeline["composition_pass_count"] = composition_passes.into();
            pipeline["scene_pass_count"] = scene_passes.into();
            pipeline["total_pass_count"] = (self.post_pass_count
                + self.outline_pass_count
                + scene_passes
                + composition_passes)
                .into();
            pipeline["presentation_time_seconds"] = self.presentation_time.into();
            value["render_pipeline"] = pipeline;
            value["scene_color_bytes"] = (u64::from(active.key.target[0])
                * u64::from(active.key.target[1])
                * if active.key.hdr { 8 } else { 4 })
            .into();
            value["tone"] = lut::receipt(
                &live.post,
                live.environment
                    .as_ref()
                    .map_or(self.exposure, |environment| environment.exposure as f32),
                active.key.accumulation,
            );
            value["pixel"] = pixel::receipt(
                [self.config.width, self.config.height],
                live.pixel.as_ref(),
                self.pixel_ortho,
                active.bytes,
                &self.pixel_snap().1,
                active.key.outline_targets,
                active.key.outline_normals,
            );
        }
        // Counters since the renderer was created: a frame that only edits live
        // configuration must leave all three unchanged.
        value["render_targets"]["target_allocations"] = cache.allocations.into();
        value["render_targets"]["pipeline_prepares"] = self.pipeline_prepares.into();
        value["render_targets"]["allocation_bytes"] =
            (cache.allocation_bytes + self.shadow_alloc.total_bytes()).into();
        let programs = self.programs.borrow();
        value["material_programs"]["accepted_count"] = programs.programs.len().into();
        value["material_programs"]["accepted_source_bytes"] = programs
            .programs
            .values()
            .map(|program| program.bytes)
            .sum::<usize>()
            .into();
        value["material_programs"]["pending_count"] = programs.tickets.len().into();
        value["material_programs"]["pending_source_bytes"] = programs
            .tickets
            .values()
            .map(|pending| pending.bytes)
            .sum::<usize>()
            .into();
        value.to_string()
    }
    /// Draw a detached, bounded authoring preview through the game quad path.
    /// A dedicated renderer/canvas keeps its camera and GPU cache independent.
    /// This method has no simulation reference and cannot advance effect clocks.
    /// Detached projection only: this method has no simulation or source authority.
    pub fn draw_trails_preview_json(&mut self, json: &str) -> Result<(), RenderError> {
        if json.len() > 2_000_000 {
            return Err(error("Trail preview JSON exceeds 2 MB"));
        }
        let strips: Vec<engine_features::TrailRenderStrip> =
            serde_json::from_str(json).map_err(error)?;
        self.draw_entities_with_trails(&[], &[], &strips)
    }
    pub fn draw_particles_preview_json(&mut self, json: &str) -> Result<(), RenderError> {
        if json.len() > 2 * 1024 * 1024 {
            return Err(error("Particle preview exceeds 2 MiB"));
        }
        let particles: Vec<engine_features::ParticleRenderInstance> =
            serde_json::from_str(json).map_err(error)?;
        if particles.len() > 2048 {
            return Err(error("Particle preview supports at most 2048 particles"));
        }
        self.draw_entities(&[], &particles)
    }
}
impl SceneRenderer {
    fn scene_pipelines(&self) -> &ScenePipelines {
        match self.active_accumulation {
            post::Accumulation::Rgba16Float => self.scene_hdr.as_ref().unwrap_or(&self.scene_ldr),
            post::Accumulation::Rgba8UnormSrgb => self
                .scene_srgb
                .as_ref()
                .expect("sRGB scene pipelines are compiled when the configuration is admitted"),
            post::Accumulation::Rgba8Unorm => &self.scene_ldr,
        }
    }
    pub fn set_burst_scale(&mut self, scale: f32) -> Result<(), RenderError> {
        if !scale.is_finite() || !(0. ..=1.).contains(&scale) {
            return Err(error("Burst quality scale must be within 0..1"));
        }
        self.burst_scale = scale;
        Ok(())
    }
    pub fn set_presentation_tick(&mut self, tick: u64, fraction: f32) -> Result<(), RenderError> {
        let (tick, fraction) = presentation_clock::normalize(tick, fraction).map_err(error)?;
        self.presentation_tick = tick;
        self.presentation_fraction = fraction;
        Ok(())
    }
    /// Compile the `Rgba8UnormSrgb` scene and outline pipelines once; returns how many it compiled.
    fn ensure_srgb_pipelines(&mut self) -> u32 {
        if self.scene_srgb.is_some() {
            return 0;
        }
        self.scene_srgb = Some(
            self.scene_builder
                .build(wgpu::TextureFormat::Rgba8UnormSrgb),
        );
        let compiled = SceneBuilder::PIPELINES + self.post_passes.outline.ensure_srgb(&self.device);
        self.pipeline_prepares += compiled;
        compiled
    }
    pub fn set_presentation_time(&mut self, seconds: f32) -> Result<(), RenderError> {
        if !seconds.is_finite() || !(0. ..=1_000_000.).contains(&seconds) {
            return Err(error(
                "Presentation time must be finite within 0..1000000 seconds",
            ));
        }
        self.presentation_time = seconds;
        Ok(())
    }
    /// Replace game-owned 2D sprite batches drawn alongside scene sprites and tilemaps.
    /// Batches live outside the 4,096-entity cap and share the 65,536-quad 2D budget.
    pub fn set_sprite_batches(
        &mut self,
        batches: engine_model::SpriteBatches2d,
    ) -> Result<(), RenderError> {
        batches.validate().map_err(error)?;
        self.sprite_batches = Arc::new(batches);
        Ok(())
    }
    /// Install shared game-owned 2D sprite batches without cloning the instance vectors.
    /// Skips re-validation when the exact `Arc` is already staged.
    pub fn set_sprite_batches_shared(
        &mut self,
        batches: Arc<engine_model::SpriteBatches2d>,
    ) -> Result<(), RenderError> {
        if Arc::ptr_eq(&self.sprite_batches, &batches) {
            return Ok(());
        }
        batches.validate().map_err(error)?;
        self.sprite_batches = batches;
        Ok(())
    }
    /// Interpolate and install two game-owned 2D sprite batch snapshots at `alpha` in `[0, 1]`,
    /// reusing the renderer's pooled `Arc<SpriteBatches2d>` capacity in place.
    pub fn set_interpolated_sprite_batches(
        &mut self,
        previous: &engine_model::SpriteBatches2d,
        current: &engine_model::SpriteBatches2d,
        alpha: f32,
    ) -> Result<(), RenderError> {
        previous.validate().map_err(error)?;
        current.validate().map_err(error)?;
        self.sprite_batches = Arc::clone(&self.empty_sprite_batches);
        let target = Arc::make_mut(&mut self.interpolated_sprite_batches);
        engine_model::interpolate_sprite_batches_validated_into(previous, current, alpha, target)
            .map_err(error)?;
        self.sprite_batches = Arc::clone(&self.interpolated_sprite_batches);
        Ok(())
    }
    /// Zero-alloc pooled interpolation for shared `PoseFrame` sprite batch brackets:
    /// validates each `(previous, current)` `Arc` pair at most once and writes interpolated
    /// instances directly into the renderer's reusable `Arc<SpriteBatches2d>` buffer.
    pub fn set_interpolated_sprite_batches_shared(
        &mut self,
        previous: Arc<engine_model::SpriteBatches2d>,
        current: Arc<engine_model::SpriteBatches2d>,
        alpha: f32,
    ) -> Result<(), RenderError> {
        let pair_cached = self
            .validated_sprite_batch_pair
            .as_ref()
            .is_some_and(|(prev, curr)| {
                Arc::ptr_eq(prev, &previous) && Arc::ptr_eq(curr, &current)
            });
        if !pair_cached {
            let prev_already_valid = self
                .validated_sprite_batch_pair
                .as_ref()
                .is_some_and(|(_, curr)| Arc::ptr_eq(curr, &previous));
            if !prev_already_valid {
                previous.validate().map_err(error)?;
            }
            current.validate().map_err(error)?;
            self.validated_sprite_batch_pair = Some((Arc::clone(&previous), Arc::clone(&current)));
        }
        // Release the staged Arc first so `Arc::make_mut` reuses `interpolated_sprite_batches`
        // exclusively with zero cloning and zero heap allocations across 144+ Hz sub-frames.
        self.sprite_batches = Arc::clone(&self.empty_sprite_batches);
        let target = Arc::make_mut(&mut self.interpolated_sprite_batches);
        engine_model::interpolate_sprite_batches_validated_into(&previous, &current, alpha, target)
            .map_err(error)?;
        self.sprite_batches = Arc::clone(&self.interpolated_sprite_batches);
        Ok(())
    }
    /// Clear any staged game-owned 2D sprite batches from subsequent draws.
    pub fn clear_sprite_batches(&mut self) {
        self.validated_sprite_batch_pair = None;
        if !self.sprite_batches.batches.is_empty() {
            self.sprite_batches = Arc::clone(&self.empty_sprite_batches);
        }
    }
    /// Read the currently staged game-owned 2D sprite batches.
    pub fn sprite_batches(&self) -> &engine_model::SpriteBatches2d {
        &self.sprite_batches
    }
    fn fill_post_materials(
        &self,
        settings: &engine_model::PostProcessSettings,
        out: &mut Vec<MaterialKey>,
    ) -> Result<(), RenderError> {
        out.clear();
        for effect in &settings.effects {
            out.push(self.attach_program(
                MaterialKey::new(
                    [TextureKey::White; 5],
                    material::Values::default().parameters(false),
                ),
                Some(effect),
                engine_assets::ProgramDomain::Post,
            )?);
        }
        Ok(())
    }
    fn validate_post_materials(
        &self,
        settings: &engine_model::PostProcessSettings,
    ) -> Result<(), RenderError> {
        for effect in &settings.effects {
            self.validate_program(effect, engine_assets::ProgramDomain::Post)?;
        }
        Ok(())
    }
    fn selected_render_config<'a>(
        &self,
        entities: &'a [RenderEntity],
    ) -> Result<std::borrow::Cow<'a, engine_model::RenderPipeline>, RenderError> {
        let presence = EntityPresence::scan(entities);
        self.selected_render_config_with_presence(entities, presence)
    }
    fn selected_render_config_with_presence<'a>(
        &self,
        entities: &'a [RenderEntity],
        presence: EntityPresence,
    ) -> Result<std::borrow::Cow<'a, engine_model::RenderPipeline>, RenderError> {
        if !presence.render_pipeline && !presence.view_texture {
            let config = self.render_cache.borrow().manual.clone();
            config.validate().map_err(error)?;
            self.validate_post_materials(&config.post)?;
            return Ok(std::borrow::Cow::Owned(config));
        }
        let selected = if presence.render_pipeline {
            let mut authored = entities
                .iter()
                .filter(|entity| entity.active)
                .filter_map(|entity| entity.render_pipeline.as_deref());
            let selected = authored.next();
            if authored.next().is_some() {
                return Err(error("At most one active render pipeline is allowed"));
            }
            selected
        } else {
            None
        };
        let config = match selected {
            Some(pipeline) => std::borrow::Cow::Borrowed(pipeline),
            None => std::borrow::Cow::Owned(self.render_cache.borrow().manual.clone()),
        };
        // Targets are shared by every configuration with the same allocation, so
        // the live fields of the selected one are validated here, every time.
        config.validate().map_err(error)?;
        self.validate_post_materials(&config.post)?;
        for entity in entities {
            // Dormant pipelines can become active without an asset-load boundary.
            if let Some(pipeline) = &entity.render_pipeline {
                pipeline.validate().map_err(error)?;
                self.validate_post_materials(&pipeline.post)?;
            }
            if let Some(binding) = &entity.view_texture {
                binding.validate().map_err(error)?;
                if !config.views.iter().any(|view| view.id == binding.view) {
                    return Err(error(format!(
                        "Unknown view texture source {}",
                        binding.view
                    )));
                }
                if entity.terrain.is_some()
                    || entity.sprite.is_some()
                    || entity.tilemap.is_some()
                    || entity.sprite_skin.is_some()
                    || (entity.mesh_id.is_none()
                        && entity.procedural_mesh.is_none()
                        && !["box", "sphere", "capsule", "cylinder", "ring"]
                            .contains(&entity.kind.as_str()))
                {
                    return Err(error(
                        "View textures require mesh, procedural mesh or primitive geometry",
                    ));
                }
                if entity.color_texture.is_some() {
                    return Err(error("View texture conflicts with authored color texture"));
                }
            }
        }
        Ok(config)
    }
    /// The allocation `config` needs at the current surface size.
    fn allocation_key(
        &self,
        config: &engine_model::RenderPipeline,
    ) -> Result<post::AllocationKey, String> {
        let key = post::AllocationKey::new(
            config,
            [self.config.width, self.config.height],
            post::hdr_enabled(config, self.hdr_supported)?,
            self.directional_shadow_size(
                config
                    .environment
                    .as_ref()
                    .and_then(|environment| environment.shadow.as_ref()),
            ),
        );
        // Custom post targets are linear8/float; do not silently lose palette
        // precision when combining that path with the explicit sRGB scene.
        if key.accumulation == post::Accumulation::Rgba8UnormSrgb && key.custom_effects {
            return Err("Custom post effects are not available with an rgba8unorm_srgb scene; use hdr auto or tone_mapping aces".into());
        }
        // The weighted-transparency resolve is compiled for the other scene formats only.
        if key.accumulation == post::Accumulation::Rgba8UnormSrgb
            && config.transparency == engine_model::TransparencyMode::Weighted
        {
            return Err("Weighted transparency is not available with an rgba8unorm_srgb scene (pixel mode, hdr off, tone_mapping none); use sorted transparency or hdr auto".into());
        }
        Ok(key)
    }
    /// Entities whose pipelines are compiled for the other scene formats only cannot draw
    /// into the sRGB accumulation; refuse them at admission with the reason.
    fn validate_accumulation(
        &self,
        entities: &[RenderEntity],
        accumulation: post::Accumulation,
    ) -> Result<(), RenderError> {
        if accumulation != post::Accumulation::Rgba8UnormSrgb {
            return Ok(());
        }
        for entity in entities.iter().filter(|entity| entity.active) {
            if entity.surface.is_some() {
                return Err(unsupported_srgb_accumulation_error(
                    "Authored material programs (engine.surface@1)",
                ));
            }
            if entity.gpu_particle_emitter.is_some() {
                return Err(unsupported_srgb_accumulation_error("GPU particles"));
            }
        }
        Ok(())
    }
    /// Every LUT texture the grade can read is loaded and exactly `size² × size` pixels.
    fn validate_grade(&self, config: &engine_model::RenderPipeline) -> Result<(), RenderError> {
        match &config.post.lut {
            Some(lut) => lut::strips(&self.textures, lut).map(drop).map_err(error),
            None => Ok(()),
        }
    }
    /// The LUT textures every render pipeline in `entities`, and the host-selected one,
    /// declares, whether or not its blend uses them yet.
    fn lut_textures(&self, entities: &[RenderEntity]) -> BTreeSet<String> {
        let cache = self.render_cache.borrow();
        entities
            .iter()
            .filter_map(|entity| entity.render_pipeline.as_deref())
            .chain(std::iter::once(&cache.manual))
            .filter_map(|pipeline| pipeline.post.lut.as_ref())
            .flat_map(|lut| lut.texture_ids().map(str::to_owned))
            .collect()
    }
    fn scene_allocation_key(
        &self,
        config: &engine_model::RenderPipeline,
        entities: &[RenderEntity],
    ) -> Result<post::AllocationKey, String> {
        let mut key = self.allocation_key(config)?;
        let outlines = outline::requirements(
            entities,
            config
                .pixel
                .as_ref()
                .is_some_and(|pixel| pixel.outlines.enabled),
        )?;
        key.outline_targets = outlines.targets;
        key.outline_normals = outlines.normals;
        Ok(key)
    }
    fn allocation_ready(&self, config: &engine_model::RenderPipeline) -> bool {
        if self.validate_post_materials(&config.post).is_err() {
            return false;
        }
        self.allocation_key(config).is_ok_and(|key| {
            self.render_cache
                .borrow()
                .prepared
                .iter()
                .any(|prepared| prepared.key == key)
        })
    }
    pub fn render_pipeline_ready(&self, entities: &[RenderEntity]) -> bool {
        if !self.gpu_particles_ready(entities)
            || procedural::sources(entities).is_err()
            || debug::extract(entities).is_err()
            || lighting2d::extract_if_active(entities).is_err()
            || sprites::validate(entities).is_err()
        {
            return false;
        }
        self.selected_render_config(entities).is_ok_and(|config| {
            if self.validate_post_materials(&config.post).is_err() {
                return false;
            }
            self.scene_allocation_key(&config, entities)
                .is_ok_and(|key| {
                    self.render_cache
                        .borrow()
                        .prepared
                        .iter()
                        .any(|p| p.key == key)
                })
        })
    }
    pub fn prepare_scene_render_pipeline(
        &mut self,
        entities: &[RenderEntity],
    ) -> Result<Admission, RenderError> {
        // Reject malformed raw presentation before touching the prepared target cache.
        gpu_particles::validate(entities, self.gpu_particles_supported).map_err(error)?;
        self.validate_gpu_particle_textures(entities)?;
        procedural::sources(entities).map_err(error)?;
        debug::extract(entities).map_err(error)?;
        lighting2d::extract_if_active(entities).map_err(error)?;
        sprites::validate(entities).map_err(error)?;
        terrain::sources(entities).map_err(error)?;
        self.validate_environment(entities)?;
        let config = self.selected_render_config(entities)?;
        let accumulation = self.allocation_key(&config).map_err(error)?.accumulation;
        self.validate_accumulation(entities, accumulation)?;
        self.validate_grade(&config)?;
        let outlines = outline::requirements(
            entities,
            config
                .pixel
                .as_ref()
                .is_some_and(|pixel| pixel.outlines.enabled),
        )
        .map_err(error)?;
        let targets = self.stage_render_pipeline_targets(config.into_owned(), false, outlines)?;
        self.stage_gpu_particles(entities, targets)
    }
    pub fn configure_render_pipeline(&mut self, json: &str) -> Result<Admission, RenderError> {
        if json.len() > 64 * 1024 {
            return Err(error("Render configuration exceeds 64 KiB"));
        }
        let config =
            engine_model::RenderPipeline::parse_value(serde_json::from_str(json).map_err(error)?)
                .map_err(error)?;
        self.validate_grade(&config)?;
        self.stage_render_pipeline(config, true)
    }
    /// Prepare speculative targets without selecting the manual or active view.
    pub fn prepare_render_pipeline_hint(&mut self, json: &str) -> Result<Admission, RenderError> {
        if json.len() > 64 * 1024 {
            return Err(error("Render configuration exceeds 64 KiB"));
        }
        let config =
            engine_model::RenderPipeline::parse_value(serde_json::from_str(json).map_err(error)?)
                .map_err(error)?;
        self.stage_render_pipeline(config, false)
    }
    pub fn discard_render_pipeline_hints(&mut self) {
        let mut cache = self.render_cache.borrow_mut();
        cache.generation = cache.generation.wrapping_add(1);
        let (manual, active) = (cache.manual_key.clone(), cache.active_key.clone());
        cache
            .prepared
            .retain(|entry| entry.key == active || entry.key == manual);
    }
    pub fn render_pipeline_hint_ready(&self, json: &str) -> bool {
        if json.len() > 64 * 1024 {
            return false;
        }
        serde_json::from_str(json)
            .ok()
            .and_then(|value| engine_model::RenderPipeline::parse_value(value).ok())
            .is_some_and(|config| self.allocation_ready(&config))
    }
    /// Compile every lazily created pipeline, so the first frame that needs one
    /// does not stall; hosts call it behind a splash screen. Returns how many
    /// pipelines it compiled (each also counts in `pipeline_prepares`). All post
    /// pipelines are created in `create`; the scene pipelines for the sRGB
    /// accumulation (pixel mode, `hdr: off`, `tone_mapping: none`) are compiled here,
    /// together with the outline dilation pipeline for that format.
    pub fn prewarm(&mut self) -> Result<usize, RenderError> {
        Ok(self.ensure_srgb_pipelines() as usize)
    }
    fn stage_render_pipeline(
        &mut self,
        config: engine_model::RenderPipeline,
        manual: bool,
    ) -> Result<Admission, RenderError> {
        self.stage_render_pipeline_targets(config, manual, Default::default())
    }
    fn stage_render_pipeline_targets(
        &mut self,
        config: engine_model::RenderPipeline,
        manual: bool,
        outlines: outline::Requirements,
    ) -> Result<Admission, RenderError> {
        config.validate().map_err(error)?;
        let mut key = self.allocation_key(&config).map_err(error)?;
        self.validate_post_materials(&config.post)?;
        key.outline_targets = outlines.targets;
        key.outline_normals = outlines.normals;
        let mut cache = self.render_cache.borrow_mut();
        cache.generation = cache.generation.wrapping_add(1);
        let generation = cache.generation;
        if cache.prepared.iter().any(|prepared| prepared.key == key) {
            // The allocation exists; only the live configuration changes.
            if manual {
                cache.presentation_config = config.clone();
                cache.manual = config;
                cache.manual_key = key;
            }
            return Ok(platform::ready(None));
        }
        let bytes = post::validate_allocation(&key, self.max_dimension).map_err(error)?;
        let retained: u64 = cache.prepared.iter().map(|entry| entry.bytes).sum();
        if retained + cache.pending_bytes + bytes > post::MAX_TARGET_BYTES * 2 {
            return Err(error("Staged and retained render targets exceed 512 MiB"));
        }
        cache.pending_bytes += bytes;
        drop(cache);
        let allocation = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        if key.accumulation == post::Accumulation::Rgba8UnormSrgb {
            self.ensure_srgb_pipelines();
        }
        let candidate = post::prepare(
            &self.device,
            &self.post_passes,
            key.clone(),
            self.max_dimension,
        )
        .expect("allocation descriptor was validated before reservation");
        self.render_cache.borrow_mut().note_allocation(bytes);
        let checked = scope.pop();
        let allocated = allocation.pop();
        let state = self.render_cache.clone();
        let cancelled = state.clone();
        let mut reservation = platform::Reservation::new(move || {
            cancelled.borrow_mut().pending_bytes -= bytes;
        });
        Ok(platform::admission(async move {
            let failure = checked.await;
            let allocation_failure = allocated.await;
            let mut cache = state.borrow_mut();
            cache.pending_bytes -= bytes;
            reservation.disarm();
            if let Some(failure) = failure.or(allocation_failure) {
                return Err(error(format!(
                    "Render configuration GPU admission failed: {failure}"
                )));
            }
            if cache.generation != generation {
                return Err(error("Render configuration preparation was superseded"));
            }
            if manual {
                cache.presentation_config = config.clone();
                cache.manual = config;
                cache.manual_key = key;
            }
            cache.commit(candidate);
            Ok(None)
        }))
    }
    pub fn draw_entities(
        &mut self,
        entities: &[RenderEntity],
        particles: &[engine_features::ParticleRenderInstance],
    ) -> Result<(), RenderError> {
        self.draw_entities_with_trails(entities, particles, &[])
    }
    pub fn draw_entities_with_trails(
        &mut self,
        entities: &[RenderEntity],
        particles: &[engine_features::ParticleRenderInstance],
        trails: &[engine_features::TrailRenderStrip],
    ) -> Result<(), RenderError> {
        // A lost device draws nothing; the host replaces the renderer.
        if let Some(message) = self.lost_message() {
            return Err(error(message));
        }
        let presence = EntityPresence::scan(entities);
        let mut surface_cache = std::mem::take(&mut self.surface_cache);
        surface_cache.clear();
        if let Err(err) =
            self.validate_environment_cached(entities, presence, Some(&mut surface_cache))
        {
            surface_cache.clear();
            self.surface_cache = surface_cache;
            return Err(err);
        }
        self.surface_cache = surface_cache;
        let result = self.draw_entities_with_trails_inner(entities, particles, trails, presence);
        self.surface_cache.clear();
        result
    }
    fn draw_entities_with_trails_inner(
        &mut self,
        entities: &[RenderEntity],
        particles: &[engine_features::ParticleRenderInstance],
        trails: &[engine_features::TrailRenderStrip],
        presence: EntityPresence,
    ) -> Result<(), RenderError> {
        if (!particles.is_empty() || !trails.is_empty()) && presence.surface {
            let has_mesh_particles = particles.iter().any(|p| p.mesh.is_some());
            let has_vertex_program = {
                let programs = self.programs.borrow();
                entities.iter().any(|e| {
                    e.surface.as_ref().is_some_and(|surface| {
                        programs
                            .programs
                            .get(&surface.program)
                            .is_some_and(|p| p.source.vertex.is_some())
                    })
                })
            };
            if has_mesh_particles || has_vertex_program {
                let effect_owners: FastSet<&str> = particles
                    .iter()
                    .map(|p| p.emitter.as_str())
                    .chain(trails.iter().map(|t| t.emitter.as_str()))
                    .collect();
                let mesh_owners: FastSet<&str> = if has_mesh_particles {
                    particles
                        .iter()
                        .filter(|p| p.mesh.is_some())
                        .map(|p| p.emitter.as_str())
                        .collect()
                } else {
                    FastSet::default()
                };
                let programs = self.programs.borrow();
                for entity in entities
                    .iter()
                    .filter(|e| effect_owners.contains(e.id.as_str()))
                {
                    if let Some(surface) = &entity.surface
                        && (programs
                            .programs
                            .get(&surface.program)
                            .is_some_and(|p| p.source.vertex.is_some())
                            || mesh_owners.contains(entity.id.as_str()))
                    {
                        return Err(error(
                            "Effect surface programs require CPU quads/trails and fragment-only programs",
                        ));
                    }
                }
            }
        }
        if presence.mesh_lod {
            for e in entities {
                if let Some(lod) = &e.mesh_lod {
                    lod.validate().map_err(error)?;
                }
            }
        }
        let frame_debug = if presence.debug_draw {
            debug::extract(entities).map_err(error)?
        } else {
            debug::Frame::default()
        };
        if presence.gpu_particles || presence.gpu_particle_state {
            self.prepare_gpu_particles(entities)?;
        } else if self.gpu_particles_population != "{}" {
            self.gpu_particles_population.clear();
            self.gpu_particles_population.push_str("{}");
        }
        if presence.procedural_mesh || !self.procedural_meshes.is_empty() {
            self.prepare_procedural(entities)?;
        }
        let prepared_terrain_keys = if presence.terrain || !self.terrain_meshes.is_empty() {
            self.prepare_terrain(entities)?
        } else {
            BTreeSet::new()
        };
        let config = self.selected_render_config_with_presence(entities, presence)?;
        let hdr = post::hdr_enabled(&config, self.hdr_supported).map_err(error)?;
        let shadow_map_size = self.directional_shadow_size(
            config
                .environment
                .as_ref()
                .and_then(|environment| environment.shadow.as_ref()),
        );
        let accumulation = if hdr {
            post::Accumulation::Rgba16Float
        } else if config.pixel.is_some()
            && config.post.tone_mapping == engine_model::ToneMapping::None
        {
            post::Accumulation::Rgba8UnormSrgb
        } else {
            post::Accumulation::Rgba8Unorm
        };
        if accumulation == post::Accumulation::Rgba8UnormSrgb && !config.post.effects.is_empty() {
            return Err(error(
                "Custom post effects are not available with an rgba8unorm_srgb scene; use hdr auto or tone_mapping aces",
            ));
        }
        if accumulation == post::Accumulation::Rgba8UnormSrgb
            && config.transparency == engine_model::TransparencyMode::Weighted
        {
            return Err(error(
                "Weighted transparency is not available with an rgba8unorm_srgb scene (pixel mode, hdr off, tone_mapping none); use sorted transparency or hdr auto",
            ));
        }
        let scanned_outlines = if presence.outline {
            Some(outline::ScannedSources::scan(entities).map_err(error)?)
        } else {
            None
        };
        let pixel_outlines = config.pixel.as_ref().is_some_and(|p| p.outlines.enabled);
        let outlines = scanned_outlines
            .as_ref()
            .map_or_else(outline::Requirements::default, |scanned| {
                scanned.requirements(pixel_outlines)
            });
        let surface_size = [self.config.width, self.config.height];
        let prepared = self
            .render_cache
            .borrow()
            .prepared
            .iter()
            .find(|value| {
                value.key.matches(
                    &config,
                    surface_size,
                    hdr,
                    shadow_map_size,
                    outlines.targets,
                    outlines.normals,
                )
            })
            .cloned()
            .ok_or_else(|| {
                error("Render configuration is not prepared; await prepare_scene_render_pipeline before candidate admission")
            })?;
        if let Some(scanned) = &scanned_outlines {
            self.outline_frame.apply_sources(scanned);
        } else {
            self.outline_frame.clear();
        }
        self.outline_pass_count = 0;
        if presence.surface || presence.gpu_particles {
            self.validate_accumulation(entities, accumulation)?;
        }
        // Resolved before any draw state changes, so a missing strip fails cleanly.
        self.grade = match &config.post.lut {
            Some(lut) => {
                let strips = lut::strips(&self.textures, lut).map_err(error)?;
                Some(self.post_passes.tone.lut.grade(&self.device, lut, strips))
            }
            None => self.post_passes.tone.lut.preset_grade(
                &self.device,
                &self.queue,
                config.post.lut_preset,
            ),
        };
        // All consumers are absent from producer views. No target is ever read
        // while attached for writing, and no previous-frame state enters saves.
        // Avoid cloning the entire entity slice when view-texture consumers only
        // hold mesh/primitive presentation; filter them inline in draw_view_staged.
        let has_view_textures = !prepared.views.is_empty() && presence.view_texture;
        // Bind groups retain TextureViews. Drop prior view bindings before replacing
        // targets, including same-name views resized or prepared for another scene.
        if has_view_textures || !self.view_textures.is_empty() {
            self.materials.retain(|key| {
                !key.textures
                    .iter()
                    .any(|t| matches!(t, TextureKey::View(_)))
            });
            self.view_textures.clear();
        }
        if has_view_textures {
            for (view, target) in config.views.iter().zip(&prepared.views) {
                let output = target.output(config.post.fxaa).clone();
                self.view_textures.push((
                    view.id.clone(),
                    GpuTexture {
                        srgb: output.clone(),
                        linear: output,
                        sampler: self.view_texture_sampler.clone(),
                    },
                ));
            }
        }
        let needs_filtered_clone = has_view_textures
            && entities.iter().any(|e| {
                e.view_texture.is_some()
                    && (e.light.is_some()
                        || e.light2d.is_some()
                        || e.decal.is_some()
                        || e.debug_draw.is_some()
                        || e.environment_lighting.is_some()
                        || e.reflection_probe.is_some()
                        || e.gpu_particle_emitter.is_some()
                        || e.instance_set.is_some()
                        || e.instance_burst.is_some()
                        || e.surface.is_some()
                        || e.sprite.is_some()
                        || e.tilemap.is_some()
                        || e.sprite_skin.is_some()
                        || (presence.decal
                            && entities.iter().any(|other| {
                                other
                                    .decal
                                    .as_ref()
                                    .is_some_and(|decal| decal.receiver == e.id)
                            })))
            });
        let (source_entities, exclude_view_textures) = if !needs_filtered_clone {
            (std::borrow::Cow::Borrowed(entities), has_view_textures)
        } else {
            (
                std::borrow::Cow::Owned(
                    entities
                        .iter()
                        .filter(|e| e.view_texture.is_none())
                        .cloned()
                        .collect::<Vec<_>>(),
                ),
                false,
            )
        };
        // Authored settings belong to this draw only. Restore host defaults even
        // when a view fails, so later scenes cannot inherit a removed owner.
        let host_environment = (
            self.light_direction,
            self.light_color,
            self.ambient,
            self.fog_color,
            self.clear_color,
            self.exposure,
            self.fog_density,
            self.fog_height_falloff,
            self.fog_base_height,
            self.fog_sun_scatter,
            self.fog_start_distance,
            self.ibl_specular,
            self.hemisphere_ambient,
            self.specular_aa,
            self.contact_shadow,
            self.sky_settings,
            self.shadows,
        );
        if let Some(environment) = &config.environment {
            self.light_direction =
                Vec3::from_array(environment.light_direction.map(|value| value as f32)).normalize();
            self.light_color = Vec3::from_array(environment.light_color.map(|value| value as f32));
            self.ambient = Vec3::from_array(environment.ambient.map(|value| value as f32));
            self.fog_color = Vec3::from_array(environment.fog_color.map(|value| value as f32));
            self.clear_color = environment.clear_color.map(|value| value as f32);
            self.exposure = environment.exposure as f32;
            self.fog_density = environment.fog_density as f32;
            self.fog_height_falloff = environment.fog.height_falloff;
            self.fog_base_height = environment.fog.base_height;
            self.fog_sun_scatter = environment.fog.sun_scatter;
            self.fog_start_distance = environment.fog.start_distance;
            self.ibl_specular = environment.ibl_specular;
            self.hemisphere_ambient = environment.hemisphere_ambient;
            self.specular_aa = environment.specular_aa;
            self.contact_shadow = environment.contact_shadow;
            self.sky_settings = environment.sky;
            self.shadows = environment.shadows;
            self.shadow_settings = environment.shadow;
        }
        self.active_view_size = prepared.primary.size;
        self.update_camera();
        {
            let mut cache = self.render_cache.borrow_mut();
            if cache.presentation_config != *config {
                cache.presentation_config = config.as_ref().clone();
            }
        }
        self.drawing_views = true;
        let primary_camera = self.camera;
        let primary_perspective = primary_camera.perspective;
        let primary_flags = (self.grid, self.gizmos);
        self.active_hdr = prepared.key.hdr;
        self.active_accumulation = prepared.key.accumulation;
        self.post_pass_count = 0;
        let mut view_receipt_count = 0usize;
        let result: Result<(), RenderError> = (|| {
            // draw_view submits before the next view writes shared camera,
            // light and instance buffers. Encoding all views and submitting
            // only once would let earlier views observe the final camera.
            self.snapping_primary = false;
            for (view, target) in config.views.iter().zip(&prepared.views) {
                self.camera = Camera::from_view_camera(&view.camera).map_err(error)?;
                self.active_view_size = target.size;
                self.grid = false;
                self.gizmos = false;
                self.update_camera();
                let before = self.post_pass_count;
                let view_debug = matches!(source_entities, std::borrow::Cow::Borrowed(_))
                    .then_some(&frame_debug);
                self.draw_view(
                    &source_entities,
                    particles,
                    trails,
                    target,
                    &config.post,
                    exclude_view_textures,
                    view_debug,
                    presence,
                )?;
                if let Some(slot) = self.view_receipts.get_mut(view_receipt_count) {
                    if slot.id != view.id {
                        slot.id.clear();
                        slot.id.push_str(&view.id);
                    }
                    slot.size = view.size;
                    slot.instances = self.mesh_instance_count;
                    slot.mesh_batches = self.mesh_batch_count;
                    slot.lod_culled = self.lod_culled;
                    slot.sprite_visibility = self.sprite_visibility;
                    slot.gpu_particles.clear();
                    slot.gpu_particles
                        .extend(self.gpu_particle_receipts.iter().cloned());
                    slot.sprite_batches = self.sprite_batch_count;
                    slot.post_passes = self.post_pass_count - before;
                } else {
                    self.view_receipts.push(ViewReceipt {
                        id: view.id.clone(),
                        size: view.size,
                        instances: self.mesh_instance_count,
                        mesh_batches: self.mesh_batch_count,
                        lod_culled: self.lod_culled,
                        sprite_visibility: self.sprite_visibility,
                        gpu_particles: self.gpu_particle_receipts.clone(),
                        sprite_batches: self.sprite_batch_count,
                        post_passes: self.post_pass_count - before,
                    });
                }
                view_receipt_count += 1;
            }
            self.view_receipts.truncate(view_receipt_count);
            self.snapping_primary = true;
            self.camera = primary_camera;
            self.grid = primary_flags.0;
            self.gizmos = primary_flags.1;
            self.active_view_size = prepared.primary.size;
            if let Some(pixel) = &config.pixel
                && !self.camera.perspective
            {
                // The projection spans the overscanned target in internal pixels of
                // `pixel_world_size`; the visible image is its centre.
                self.camera.ortho_height =
                    (prepared.primary.size[1] as f64 * pixel.pixel_world_size) as f32;
            }
            self.update_camera();
            // Only the primary target carries overscan; the dither pattern is anchored
            // to the visible internal image, and every other target is its own image.
            if let Some(grade) = &mut self.grade {
                grade.overscan = config.pixel.as_ref().map_or_else(
                    || config.resolution.as_ref().map_or(0, |r| r.overscan),
                    |pixel| pixel.overscan,
                );
            }
            // Pixel snap applies to the orthographic primary view only; the other
            // views draw the simulation's positions.
            let snap_view = self.snap_view(config.pixel.as_ref());
            let (primary_entities, snap) = if presence.pixel_snap {
                stability::snap_entities(entities, snap_view.as_ref())
            } else {
                (
                    std::borrow::Cow::Borrowed(entities),
                    stability::SnapReceipt::default(),
                )
            };
            self.snap_receipt = snap;
            let (primary_entities, sprites) = if presence.pixel_sprite {
                self.with_pixel_sprites(
                    primary_entities,
                    snap_view.as_ref(),
                    config.pixel.as_ref().map_or(0., |p| p.pixel_world_size),
                )
            } else {
                (primary_entities, pixel_sprites::Receipt::default())
            };
            self.pixel_sprite_receipt = sprites;
            let primary_debug = (matches!(primary_entities, std::borrow::Cow::Borrowed(_))
                || (frame_debug.depth.is_empty() && frame_debug.overlay.is_empty()))
            .then_some(&frame_debug);
            self.draw_view(
                &primary_entities,
                particles,
                trails,
                &prepared.primary,
                &config.post,
                false,
                primary_debug,
                presence,
            )?;
            Ok(())
        })();
        (
            self.light_direction,
            self.light_color,
            self.ambient,
            self.fog_color,
            self.clear_color,
            self.exposure,
            self.fog_density,
            self.fog_height_falloff,
            self.fog_base_height,
            self.fog_sun_scatter,
            self.fog_start_distance,
            self.ibl_specular,
            self.hemisphere_ambient,
            self.specular_aa,
            self.contact_shadow,
            self.sky_settings,
            self.shadows,
        ) = host_environment;
        self.shadow_settings = None;
        self.drawing_views = false;
        self.snapping_primary = true;
        self.camera = primary_camera;
        self.grid = primary_flags.0;
        self.gizmos = primary_flags.1;
        self.active_view_size = prepared.primary.size;
        self.update_camera();
        // Do not let per-draw material groups pin outputs after the target cache
        // retires a failed/superseded candidate. GPU submissions retain their own
        // references; the cache alone owns persistent target allocations.
        if !self.view_textures.is_empty() {
            self.materials.retain(|key| {
                !key.textures
                    .iter()
                    .any(|t| matches!(t, TextureKey::View(_)))
            });
            self.view_textures.clear();
        }
        self.grade = None;
        result?;
        let frame = if let Some(surface) = &self.surface {
            Some(match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(frame)
                | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
                wgpu::CurrentSurfaceTexture::Outdated => {
                    surface.configure(&self.device, &self.config);
                    return Ok(());
                }
                wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                    return Ok(());
                }
                wgpu::CurrentSurfaceTexture::Lost => {
                    return Err(self.surface_lost());
                }
                wgpu::CurrentSurfaceTexture::Validation => {
                    return Err(error("GPU surface validation failed"));
                }
            })
        } else {
            None
        };
        let view = if let Some(frame) = &frame {
            frame.texture.create_view(&Default::default())
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.offscreen_output
                    .as_ref()
                    .ok_or_else(|| error("Missing offscreen output"))?
                    .clone()
            }
            #[cfg(target_arch = "wasm32")]
            {
                return Err(error("Browser renderer requires a surface"));
            }
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Compose named views"),
            });
        let surface = [self.config.width, self.config.height];
        if let Some(pixel) = &config.pixel {
            let linear_view = frame
                .as_ref()
                .and_then(|frame| self.post_passes.compose.linear_view(&frame.texture));
            self.post_passes.compose.draw_pixel(
                &self.queue,
                &mut encoder,
                &prepared.compose,
                &config,
                &compose::PixelDraw {
                    settings: pixel,
                    fit: &pixel::fit(surface, pixel),
                    primary: &prepared.primary.tone,
                    over: linear_view.as_ref().unwrap_or(&view),
                    compensation: self.primary_compensation(),
                },
                &view,
                surface,
            );
        } else {
            self.post_passes.compose.draw(
                &self.queue,
                &mut encoder,
                &prepared.compose,
                &config,
                &view,
                surface,
                self.primary_compensation(),
            );
        }
        self.ui_views
            .draw(self, &mut encoder, &view, &prepared, &config)?;
        #[cfg(not(target_arch = "wasm32"))]
        self.ui_overlay.draw(&mut encoder, &view);
        self.queue.submit([encoder.finish()]);
        if let Some(frame) = frame {
            self.queue.present(frame);
        }
        self.pixel_ortho = !primary_perspective;
        {
            let mut cache = self.render_cache.borrow_mut();
            if cache.active_key != prepared.key {
                cache.active_key = prepared.key.clone();
            }
            if cache.active_config != *config {
                cache.active_config = config.into_owned();
            }
        }
        self.finish_gpu_particles();
        if presence.terrain {
            self.terrain_active = prepared_terrain_keys;
            self.terrain_meshes
                .retain(|key, _| self.terrain_active.contains(key));
        } else if !self.terrain_active.is_empty() || !self.terrain_meshes.is_empty() {
            self.terrain_active.clear();
            self.terrain_meshes.clear();
        }
        self.frame_count = self.frame_count.wrapping_add(1);
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.offscreen_ready = self.offscreen_output.is_some();
        }
        Ok(())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "renderer_tests.rs"]
mod tests;

#[cfg(all(test, feature = "native"))]
#[path = "renderer_capabilities_tests.rs"]
mod capabilities_parity_tests;
