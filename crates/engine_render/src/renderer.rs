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
#[path = "renderer_sort.rs"]
mod sort;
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
#[cfg(not(target_arch = "wasm32"))]
#[path = "renderer_ui_overlay.rs"]
mod ui_overlay;

/// CPU-only decoded data. Hosts may create these on background workers; GPU
/// upload and cache publication remain on the renderer's owning thread.
pub struct PreparedMesh {
    linear_images: BTreeMap<usize, texture::Image>,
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
        let linear_images = parsed
            .images
            .iter()
            .map(|(id, image)| (*id, texture::linear_image(image)))
            .collect();
        let bounds = parsed
            .primitives
            .iter()
            .map(|p| skin::bounds(p.vertices.iter().map(|v| Vec3::from_array(v.position))).unwrap())
            .collect();
        Ok(Self {
            source_bytes: bytes.len(),
            parsed,
            linear_images,
            bounds,
        })
    }
}
pub struct PreparedTexture {
    image: texture::Image,
    linear: texture::Image,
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
            linear: texture::linear_image(&image),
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
    skin: Option<usize>,
    material: MaterialKey,
    material_slot: usize,
    blended: bool,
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
        {
            last.end = pos + 1;
            continue;
        }
        out.push(sprites::QuadBatch {
            texture: quad.texture,
            surface: quad.surface,
            normal_texture: quad.normal_texture,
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
    material_slot: Option<usize>,
    skin: Option<Option<usize>>,
    dynamic_instances_bound: bool,
    geometry: Option<Geometry>,
}

#[derive(Default)]
struct ViewContainers {
    group_map: FastMap<GroupKey, usize>,
    group_keys: Vec<GroupKey>,
    group_lists: Vec<Vec<Instance>>,
    group_order: Vec<usize>,
    batches: Vec<Batch>,
    sprite_materials: Vec<MaterialKey>,
    sprite_material_used: Vec<bool>,
    sprite_material_slots: Vec<usize>,
    sprite_material_cache: FastMap<(Option<usize>, Option<TextureId>), usize>,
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
    sprite_sort_order: Vec<u32>,
    transparent: Vec<TransparentPending<'static>>,
    transparent_order: Vec<particles::TransparentEntry<'static>>,
    transparent_draws: Vec<TransparentDraw<'static>>,
    decal_source: Vec<[Vec3; 3]>,
    lighting2d_scratch: Option<Box<lighting2d::Uniforms>>,
    trail_scratch: trails::Scratch,
    trail_chunks: Vec<trails::Chunk<'static>>,
}

impl ViewContainers {
    fn recycle(&mut self) {
        self.group_map.clear();
        self.group_keys.clear();
        let mut retained_instances = 0usize;
        for list in &mut self.group_lists {
            list.clear();
            let bytes = list.capacity() * std::mem::size_of::<Instance>();
            if retained_instances + bytes > staging::PER_BUFFER_LIMIT {
                *list = Vec::new();
            } else {
                retained_instances += bytes;
            }
        }
        if self.group_lists.len() > 256 {
            self.group_lists.truncate(256);
        }
        self.group_order.clear();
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
        self.sprite_sort_order.clear();
        self.decal_source.clear();
        if self.decal_source.capacity() * std::mem::size_of::<[Vec3; 3]>()
            > staging::PER_BUFFER_LIMIT
        {
            self.decal_source = Vec::new();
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
        // Retain sprite_quads up to 2x MAX_2D_QUADS so 16k-65k sprite + particle frames
        // never drop and reallocate their quad buffer every frame.
        if self.sprite_quads.capacity() > engine_model::MAX_2D_QUADS * 2 {
            self.sprite_quads = Vec::new();
        }
        if self.sprite_sort_order.capacity() * std::mem::size_of::<u32>()
            > staging::PER_BUFFER_LIMIT
        {
            self.sprite_sort_order = Vec::new();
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

struct ViewScratch {
    uploads: staging::Buffers<Instance, sprites::Instance>,
    particles: particle_scratch::Pool,
    containers: ViewContainers,
}

/// Everything needed to compile a [`ScenePipelines`] for one scene format. The sRGB set
/// is built on first use (pixel mode with `tone_mapping: none`), so the inputs are kept.
struct SceneBuilder {
    device: wgpu::Device,
    shader: wgpu::ShaderModule,
    material_pipeline_layout: wgpu::PipelineLayout,
    simple_layout: wgpu::PipelineLayout,
    camera_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    soft_layout: wgpu::BindGroupLayout,
    default_program: String,
}
impl SceneBuilder {
    /// The render pipelines in one [`ScenePipelines`].
    const PIPELINES: u32 = 17;

    fn build(&self, format: wgpu::TextureFormat) -> ScenePipelines {
        let (device, shader) = (&self.device, &self.shader);
        let (material_pipeline_layout, simple_layout) =
            (&self.material_pipeline_layout, &self.simple_layout);
        let (camera_layout, texture_layout) = (&self.camera_layout, &self.texture_layout);
        let (material_layout, soft_layout) = (&self.material_layout, &self.soft_layout);
        let default_program = &self.default_program;
        let make_trails = |format, depth_test, additive| {
            trails_gpu::pipeline(
                device,
                trails_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                },
                trails_gpu::Configuration {
                    oit: None,
                    depth_test,
                    additive,
                    format,
                    program: default_program,
                },
            )
        };
        let make_cutout = |kind| {
            sprites_gpu::cutout_pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                },
                kind,
                format,
                default_program,
            )
        };
        ScenePipelines {
            outline_depth: geometry_pipeline_mode(
                device,
                shader,
                material_pipeline_layout,
                wgpu::TextureFormat::Rgba8Unorm,
                GeometryPass::Outline,
            ),
            outline_normals: geometry_pipeline_mode(
                device,
                shader,
                material_pipeline_layout,
                wgpu::TextureFormat::Rgba8Unorm,
                GeometryPass::OutlineNormals,
            ),
            soft_depth: geometry_pipeline_kind(
                device,
                shader,
                material_pipeline_layout,
                wgpu::TextureFormat::Rgba8Unorm,
                false,
                false,
                true,
            ),
            trails: make_trails(format, true, false),
            additive_trails: make_trails(format, true, true),
            trails_xy: make_trails(format, false, false),
            additive_trails_xy: make_trails(format, false, true),
            sprites: sprites_gpu::pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                },
                sprites_gpu::Configuration {
                    oit: None,
                    depth_test: false,
                    additive: false,
                    format,
                    program: default_program,
                },
            ),
            additive_sprites: sprites_gpu::pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                },
                sprites_gpu::Configuration {
                    oit: None,
                    depth_test: false,
                    additive: true,
                    format,
                    program: default_program,
                },
            ),
            sprites_cutout: make_cutout(sprites_gpu::Cutout::Color),
            sprites_cutout_outline: make_cutout(sprites_gpu::Cutout::Outline),
            sprites_cutout_outline_normals: make_cutout(sprites_gpu::Cutout::OutlineNormals),
            opaque: geometry_pipeline(
                device,
                shader,
                material_pipeline_layout,
                format,
                false,
                false,
            ),
            blend: geometry_pipeline(
                device,
                shader,
                material_pipeline_layout,
                format,
                false,
                true,
            ),
            grid: line_pipeline(device, shader, simple_layout, format, false),
            particles: sprites_gpu::pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                },
                sprites_gpu::Configuration {
                    oit: None,
                    depth_test: true,
                    additive: false,
                    format,
                    program: default_program,
                },
            ),
            additive_particles: sprites_gpu::pipeline(
                device,
                sprites_gpu::Layouts {
                    camera: camera_layout,
                    texture: texture_layout,
                    material: material_layout,
                    soft: soft_layout,
                },
                sprites_gpu::Configuration {
                    oit: None,
                    depth_test: true,
                    additive: true,
                    format,
                    program: default_program,
                },
            ),
        }
    }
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
    shadow_sampler: wgpu::Sampler,
    shadow_alloc: stability::ShadowAlloc,
    /// The authored shadow box of the draw in progress; None is today's refit.
    shadow_settings: Option<engine_model::ShadowSettings>,
    snap_receipt: stability::SnapReceipt,
    pixel_sprite_receipt: pixel_sprites::Receipt,
    dither_skipped: usize,
    local_shadow_faces: usize,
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
}

impl SceneRenderer {
    #[cfg(target_arch = "wasm32")]
    pub async fn create(
        canvas: web_sys::HtmlCanvasElement,
        backend: &str,
    ) -> Result<SceneRenderer, RenderError> {
        let requested = match backend {
            "auto" => wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL,
            "webgpu" => {
                if !cfg!(feature = "webgpu") {
                    return Err(error("WebGPU is not compiled into this build"));
                }
                wgpu::Backends::BROWSER_WEBGPU
            }
            "webgl" => {
                if !cfg!(feature = "webgl") {
                    return Err(error("WebGL2 is not compiled into this build"));
                }
                wgpu::Backends::GL
            }
            _ => return Err(error("Backend must be auto, webgpu, or webgl")),
        };
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = requested;
        let instance = if backend == "auto" {
            wgpu::util::new_instance_with_webgpu_detection(descriptor).await
        } else {
            wgpu::Instance::new(descriptor)
        };
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(error)?;
        let size = [canvas.width(), canvas.height()];
        Self::create_for_surface(instance, Some(surface), size, backend, canvas).await
    }

    /// Create the same scene renderer on a host-owned native window surface.
    /// The surface must retain its window owner (for example an `Arc<Window>`).
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn create_native(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        size: [u32; 2],
    ) -> Result<Self, RenderError> {
        Self::create_for_surface(instance, Some(surface), size, "native").await
    }

    /// Native GPU renderer with no window, display handle, surface or event loop.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn create_native_offscreen(size: [u32; 2]) -> Result<Self, RenderError> {
        capture::dimensions(size)?;
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        Self::create_for_surface(instance, None, size, "native_offscreen").await
    }
    async fn create_for_surface(
        instance: wgpu::Instance,
        surface: Option<wgpu::Surface<'static>>,
        size: [u32; 2],
        backend: &str,
        #[cfg(target_arch = "wasm32")] canvas: web_sys::HtmlCanvasElement,
    ) -> Result<Self, RenderError> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: surface.as_ref(),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(error)?;
        let info = adapter.get_info();
        let backend_name = backend_label(info.backend);
        let hdr_features = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba16Float);
        let hdr_supported = hdr_features.allowed_usages.contains(
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        ) && hdr_features
            .flags
            .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE);
        let adapter_limits = adapter.limits();
        let gpu_particles_supported = info.backend != wgpu::Backend::Gl
            && adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
            && adapter_limits.max_storage_buffers_per_shader_stage >= 1
            && adapter_limits.max_storage_buffer_binding_size >= 393216
            && adapter_limits.max_compute_invocations_per_workgroup >= 64
            && adapter_limits.max_compute_workgroup_size_x >= 64
            && adapter_limits.max_compute_workgroups_per_dimension >= 128;
        let mut limits = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter_limits);
        if gpu_particles_supported {
            limits.max_storage_buffers_per_shader_stage = 1;
            limits.max_storage_buffer_binding_size = 393216;
            limits.max_compute_invocations_per_workgroup = 64;
            limits.max_compute_workgroup_size_x = 64;
            limits.max_compute_workgroup_size_y = 1;
            limits.max_compute_workgroup_size_z = 1;
            limits.max_compute_workgroups_per_dimension = 128;
        }
        let max_dimension = limits.max_texture_dimension_2d;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Scene renderer"),
                required_limits: limits,
                required_features: wgpu::Features::empty(),
                ..Default::default()
            })
            .await
            .map_err(error)?;
        let fault = Arc::new(Mutex::new(None));
        let validation_fault = fault.clone();
        device.on_uncaptured_error(Arc::new(move |gpu_error| {
            let message = format!("GPU validation error: {gpu_error}");
            platform::log_error(&message);
            if let Ok(mut slot) = validation_fault.lock() {
                *slot = Some(message);
            }
        }));
        let lost = status::LostSlot::default();
        device.set_device_lost_callback(status::on_device_lost(lost.clone()));
        let width = size[0].clamp(1, max_dimension);
        let height = size[1].clamp(1, max_dimension);
        #[cfg(not(target_arch = "wasm32"))]
        let mut supported_present_modes = vec![wgpu::PresentMode::Fifo];
        let config = if let Some(surface) = &surface {
            let mut config = surface
                .get_default_config(&adapter, width, height)
                .ok_or_else(|| error("No supported surface format"))?;
            let surface_caps = surface.get_capabilities(&adapter);
            #[cfg(not(target_arch = "wasm32"))]
            if !surface_caps.present_modes.is_empty() {
                supported_present_modes = surface_caps.present_modes;
            }
            if let Some(format) = surface_caps
                .formats
                .into_iter()
                .find(wgpu::TextureFormat::is_srgb)
            {
                config.format = format;
            }
            // A surface that is not sRGB (a WebGPU canvas) is viewable as sRGB, which
            // pixel mode's translucent `rect` views blend through.
            config.view_formats = compose::surface_view_formats(config.format);
            surface.configure(&device, &config);
            config
        } else {
            wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: post::DISPLAY_FORMAT,
                color_space: wgpu::SurfaceColorSpace::Auto,
                width,
                height,
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 2,
                alpha_mode: wgpu::CompositeAlphaMode::Auto,
                view_formats: vec![],
            }
        };
        let camera_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Scene lighting and camera"),
            contents: bytemuck::bytes_of(&Uniforms::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let lighting2d_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Flat XY lights and occluder edges"),
            contents: bytemuck::bytes_of(&lighting2d::Uniforms::default()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Scene uniform layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let camera_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Scene uniforms"),
            layout: &camera_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lighting2d_buffer.as_entire_binding(),
                },
            ],
        });
        let shadow_size = 2048.min(max_dimension);
        let shadow_depth = texture_view(
            &device,
            1,
            1,
            wgpu::TextureFormat::Depth32Float,
            true,
            "Directional shadow placeholder",
        );
        let local_shadow_depth = texture_view(
            &device,
            1,
            1,
            wgpu::TextureFormat::Depth32Float,
            true,
            "Local shadow atlas placeholder",
        );
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("PCF shadow comparison"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Shadow sampling layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let shadow_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Shadow comparison map"),
            layout: &shadow_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&shadow_depth),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&local_shadow_depth),
                },
            ],
        });
        let skin_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Per-draw skin palette"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(4096),
                },
                count: None,
            }],
        });
        let identity_skin = skin_binding(&device, &skin_layout, &[Mat4::IDENTITY; 64]);
        let texture_layout = texture_gpu::layout(&device);
        let soft_layout = soft_particles::layout(&device);
        let white_image = texture::from_rgba(1, 1, vec![255; 4]);
        let white_texture = GpuTexture {
            srgb: texture_gpu::upload(&device, &queue, &white_image),
            linear: texture_gpu::upload_encoded(&device, &queue, &white_image, false),
            sampler: texture_gpu::create_sampler(&device, texture::Sampler::default()),
        };
        let material_layout = material_gpu::layout(&device);
        let default_program = program_shader::default_program();
        // Renderer pipelines, including optional outline entrypoints, are admitted
        // as one device candidate. Backend validation errors must not escape uncaught.
        let pipeline_oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let pipeline_validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Scene PBR and editor overlays"),
            source: wgpu::ShaderSource::Wgsl(program_shader::mesh(&default_program).into()),
        });
        let material_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Scene material pipeline"),
                bind_group_layouts: &[
                    Some(&camera_layout),
                    Some(&shadow_layout),
                    Some(&material_layout),
                    Some(&skin_layout),
                ],
                immediate_size: 0,
            });
        let simple_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Shadow and editor pipeline"),
            bind_group_layouts: &[Some(&camera_layout)],
            immediate_size: 0,
        });
        let shadow_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Shadow skin pipeline"),
                bind_group_layouts: &[
                    Some(&camera_layout),
                    None,
                    Some(&material_layout),
                    Some(&skin_layout),
                ],
                immediate_size: 0,
            });
        let scene_builder = SceneBuilder {
            device: device.clone(),
            shader: shader.clone(),
            material_pipeline_layout: material_pipeline_layout.clone(),
            simple_layout: simple_layout.clone(),
            camera_layout: camera_layout.clone(),
            texture_layout: texture_layout.clone(),
            material_layout: material_layout.clone(),
            soft_layout: soft_layout.clone(),
            default_program: default_program.clone(),
        };
        let scene_ldr = scene_builder.build(wgpu::TextureFormat::Rgba8Unorm);
        let scene_hdr =
            hdr_supported.then(|| scene_builder.build(wgpu::TextureFormat::Rgba16Float));
        let oit = hdr_supported.then(|| {
            oit::Pipelines::new(
                &device,
                &shader,
                &material_pipeline_layout,
                sprites_gpu::Layouts {
                    camera: &camera_layout,
                    texture: &texture_layout,
                    material: &material_layout,
                    soft: &soft_layout,
                },
                trails_gpu::Layouts {
                    camera: &camera_layout,
                    texture: &texture_layout,
                    material: &material_layout,
                    soft: &soft_layout,
                },
                &default_program,
            )
        });
        let shadow_pipeline = geometry_pipeline(
            &device,
            &shader,
            &shadow_pipeline_layout,
            config.format,
            true,
            false,
        );
        let overlay_pipeline =
            line_pipeline(&device, &shader, &simple_layout, post::DISPLAY_FORMAT, true);
        let debug_depth_pipeline = line_pipeline(
            &device,
            &shader,
            &simple_layout,
            post::DISPLAY_FORMAT,
            false,
        );
        let trail_capacity = 256;
        let trail_buffer = trails_gpu::vertex_buffer(&device, trail_capacity);
        let particle_capacity = 256;
        let particle_buffer = sprites_gpu::instance_buffer(&device, particle_capacity);
        let white_sprite = texture_gpu::bind(
            &device,
            &texture_layout,
            &white_texture.srgb,
            texture::Sampler::default(),
        );
        let sprite_capacity = 256;
        let sprite_buffer = sprites_gpu::instance_buffer(&device, sprite_capacity);
        let post_passes =
            post::Passes::new(&device, config.format, hdr_supported, soft_layout.clone());
        let default_pipeline = engine_model::RenderPipeline::default();
        let default_key = post::AllocationKey::new(
            &default_pipeline,
            [width, height],
            hdr_supported,
            shadow_size,
        );
        let prepared =
            post::prepare(&device, &post_passes, default_key, max_dimension).map_err(error)?;
        let render_cache = Rc::new(RefCell::new(post::Cache {
            manual: default_pipeline.clone(),
            manual_key: prepared.key.clone(),
            active_key: prepared.key.clone(),
            presentation_config: default_pipeline.clone(),
            active_config: default_pipeline,
            allocations: 1,
            allocation_bytes: prepared.bytes,
            prepared: vec![Rc::new(prepared)],
            generation: 0,
            pending_bytes: 0,
        }));
        let cube_geometry = primitives::cube_geometry();
        let sphere_geometry = primitives::sphere_geometry();
        let cube = mesh(
            &device,
            cube_geometry.0,
            cube_geometry.1.into_iter().map(u32::from).collect(),
            [1.; 3],
            0.65,
            0.0,
        );
        let sphere = mesh(
            &device,
            sphere_geometry.0,
            sphere_geometry.1.into_iter().map(u32::from).collect(),
            [1.; 3],
            0.65,
            0.0,
        );
        let curved = ["capsule", "cylinder", "ring"].map(|kind| {
            let (v, i) = primitives::curved_geometry(kind);
            mesh(
                &device,
                v,
                i.into_iter().map(u32::from).collect(),
                [1.; 3],
                0.65,
                0.,
            )
        });
        let instance_capacity = 256;
        let instance_buffer = instance_buffer(&device, instance_capacity);
        let line_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Editor world lines"),
            size: (4096 + 2 * engine_model::MAX_DEBUG_SEGMENTS) as u64
                * std::mem::size_of::<LineVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let capabilities = serde_json::json!({
            "backend":format!("{:?}",info.backend), "adapter":info.name, "requested_backend":backend,
            "renderer":"Rust / wgpu 30.0.1", "profile":"scene renderer",
            "max_texture_dimension":max_dimension, "instancing":true, "depth_buffer":true,
            "meshes":["box","sphere","capsule","cylinder","ring","GLB static triangle primitives","GLB weighted skinned primitives"],
            "lighting":"GGX metallic/roughness + directional + ambient + 16 authored point/spot/rect lights",
            "shadows":true, "shadow_map_size":shadow_size, "shadow_filter":"four-tap comparison PCF",
            "tone_mapping":"ACES approximation", "fog":"exponential squared",
            "camera":["perspective","orthographic","orbit","pan","zoom"],
            "selection":"deformed ray/triangle mesh picking + world bounds and axis gizmo",
            "mesh_limitations":["UV0/UV1 PNG/JPEG maps and KHR_texture_transform; no general material extensions","default sorted transparency; opt-in bounded weighted OIT is approximate, without exact refraction","point/spot/rect shadows bounded to twelve atlas faces; blend surfaces do not cast shadows","geometric picking ignores alpha pixels","skinned singular blends rejected"],
            "textures":{
                "formats":["PNG 8-bit","JPEG 8-bit"],
                "color_space":"sRGB color/emissive and linear normal/metallic-roughness",
                "mipmaps":"role-specific linear-light color or linear data box filtering", "external_sampler":"repeat / trilinear",
                "max_dimension":texture::MAX_DIMENSION, "max_decoded_bytes":texture::MAX_DECODED_BYTES,
                "cache_budget_bytes":texture::MAX_TEXTURE_CACHE_BYTES
            },
            "persistence":"renderer GPU cache; project asset persistence belongs to host"
        });
        let environment_sampler = texture_gpu::create_sampler(
            &device,
            texture::Sampler {
                v: texture::Wrap::Clamp,
                ..Default::default()
            },
        );
        let ui_views = ui_views::Views::new(&device, config.format);
        #[cfg(not(target_arch = "wasm32"))]
        let ui_overlay = ui_overlay::Overlay::new(&device, config.format);
        #[cfg(not(target_arch = "wasm32"))]
        let offscreen_output = surface
            .is_none()
            .then(|| capture::target(&device, [width, height]));
        let view_texture_sampler = texture_gpu::create_sampler(
            &device,
            texture::Sampler {
                u: texture::Wrap::Clamp,
                v: texture::Wrap::Clamp,
                ..Default::default()
            },
        );
        let pipeline_failure = pipeline_validation.pop().await;
        let allocation_failure = pipeline_oom.pop().await;
        if let Some(failure) = pipeline_failure.or(allocation_failure) {
            return Err(error(format!(
                "Renderer pipeline admission failed: {failure}"
            )));
        }
        let mut result = Self {
            #[cfg(target_arch = "wasm32")]
            canvas,
            #[cfg(not(target_arch = "wasm32"))]
            logical_size: [width as f32, height as f32],
            #[cfg(not(target_arch = "wasm32"))]
            ui_overlay,
            #[cfg(not(target_arch = "wasm32"))]
            ui_overlay_signature: None,
            #[cfg(not(target_arch = "wasm32"))]
            ui_overlay_uploads: 0,
            #[cfg(not(target_arch = "wasm32"))]
            last_ui_upload_mode: UiUploadMode::None,
            #[cfg(not(target_arch = "wasm32"))]
            last_ui_upload_bytes: 0,
            #[cfg(not(target_arch = "wasm32"))]
            supported_present_modes,
            backend_name,
            ui_views,
            ui_view_surfaces: Vec::new(),
            surface,
            #[cfg(not(target_arch = "wasm32"))]
            offscreen_output,
            #[cfg(not(target_arch = "wasm32"))]
            offscreen_ready: false,
            device,
            queue,
            config,
            scene_ldr,
            scene_hdr,
            scene_srgb: None,
            scene_builder,
            oit,
            shadow_pipeline,
            overlay_pipeline,
            debug_depth_pipeline,
            particle_buffer,
            particle_capacity,
            particle_count: 0,
            effects_receipts: [0; 3],
            decal_receiver_visits: 0,
            particle_culled: 0,
            particle_hidden: 0,
            particle_batch_count: 0,
            trail_buffer,
            trail_capacity,
            trail_statistics: Default::default(),
            trail_vertex_count: 0,
            trail_batch_count: 0,
            white_sprite,
            lighting2d_buffer,
            lighting2d_counts: [0; 3],
            lighting2d_uploaded: None,
            #[cfg(test)]
            lighting2d_uploads: 0,
            sprite_buffer,
            sprite_capacity,
            sprite_count: 0,
            sprite_batch_count: 0,
            sprite_visibility: Default::default(),
            sprite_batches: Arc::new(engine_model::SpriteBatches2d::default()),
            empty_sprite_batches: Arc::new(engine_model::SpriteBatches2d::default()),
            interpolated_sprite_batches: Arc::new(engine_model::SpriteBatches2d::default()),
            validated_sprite_batch_pair: None,
            post_passes,
            render_cache,
            hdr_supported,
            active_hdr: hdr_supported,
            active_accumulation: if hdr_supported {
                post::Accumulation::Rgba16Float
            } else {
                post::Accumulation::Rgba8Unorm
            },
            grade: None,
            active_view_size: [width, height],
            drawing_views: false,
            post_pass_count: 0,
            outline_frame: outline::Frame::default(),
            outline_pass_count: 0,
            outline_params: None,
            pixel_ortho: false,
            view_receipts: Vec::new(),
            presentation_time: 0.,
            camera_buffer,
            camera_layout,
            camera_group,
            shadow_group,
            shadow_depth,
            local_shadow_depth,
            shadow_depth_dirty: true,
            local_shadow_depth_dirty: true,
            local_shadow_uniforms: Vec::new(),
            shadow_sampler,
            shadow_alloc: stability::ShadowAlloc::default(),
            shadow_settings: None,
            snap_receipt: stability::SnapReceipt::default(),
            pixel_sprite_receipt: pixel_sprites::Receipt::default(),
            dither_skipped: 0,
            local_shadow_faces: 0,
            mesh_instance_count: 0,
            mesh_batch_count: 0,
            lod_culled: 0,
            mesh_lod_receipts: Vec::new(),
            skin_layout,
            identity_skin,
            skin_pool: Vec::new(),
            skin_draws: 0,
            toon_row_clamped: std::cell::Cell::new(0),
            skin_vertices: 0,
            texture_layout,
            soft_layout,
            environment_sampler,
            view_texture_sampler,
            environment_receipts: diagnostics::EnvironmentDraws::default(),
            white_texture,
            material_layout,
            shadow_layout,
            programs: Rc::new(RefCell::new(program_gpu::Cache::default())),
            materials: material_cache::MaterialTable::default(),
            retired_materials: material_cache::RetiredPool::default(),
            surface_cache: FastMap::default(),
            cpu_staging: staging::Pool::default(),
            particle_scratch: particle_scratch::Pool::default(),
            view_containers: ViewContainers::default(),
            material_binding_creations: 0,
            material_binding_reuses: 0,
            material_uniform_upload_bytes: 0,
            copied_view_entities: 0,
            textures: AssetMap::new(),
            view_textures: Vec::new(),
            instance_buffer,
            instance_capacity,
            instance_tables: BTreeMap::new(),
            instance_sets: BTreeMap::new(),
            instance_set_receipts: Vec::new(),
            burst_receipts: Vec::new(),
            presentation_tick: 0,
            presentation_fraction: 0.,
            burst_scale: 1.,
            instance_set_uploads: 0,
            line_buffer,
            cube,
            sphere,
            curved,
            assets: AssetMap::new(),
            terrain_meshes: AssetMap::new(),
            procedural_meshes: AssetMap::new(),
            gpu_particles_supported,
            gpu_particles: Rc::new(RefCell::new(gpu_particles::State::default())),
            gpu_particle_receipts: Vec::new(),
            gpu_particles_population: String::new(),
            terrain_active: BTreeSet::new(),
            terrain_receipts: Vec::new(),
            morph_pool: Vec::new(),
            morph_uploads: 0,
            morph_vertices: 0,
            camera: Camera::default(),
            camera_revision: 1,
            last_camera_bits: camera_bits(&Camera::default()),
            snapping_primary: true,
            render_camera: Camera::default(),
            view_projection: Mat4::IDENTITY,
            capabilities,
            selected: String::new(),
            fault,
            lost,
            pipeline_prepares: 0,
            frame_count: 0,
            pending_upload: None,
            light_count: 0,
            max_dimension,
            shadow_size,
            grid: true,
            gizmos: true,
            clear_color: [0.04, 0.055, 0.08],
            shadows: true,
            light_direction: Vec3::new(-0.5, 0.8, 0.35).normalize(),
            light_color: Vec3::new(4.8, 4.5, 4.1),
            ambient: Vec3::new(0.25, 0.3, 0.38),
            exposure: 1.0,
            fog_color: Vec3::new(0.08, 0.12, 0.18),
            fog_density: 0.003,
        };
        result.update_camera();
        Ok(result)
    }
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

    /// Configure the surface present mode (`None` = auto: Mailbox if supported, else Fifo),
    /// falling back to `Fifo` if the requested mode is unsupported. Reconfigures the surface
    /// immediately when the active mode changes.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_present_mode(&mut self, requested: Option<wgpu::PresentMode>) -> wgpu::PresentMode {
        let chosen = Self::select_present_mode(requested, &self.supported_present_modes);
        if self.config.present_mode != chosen {
            self.config.present_mode = chosen;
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
            culled_sprites: self.sprite_visibility.culled_sprites,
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
        const _: () = assert!(engine_model::MAX_LIGHTS2D == 8);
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
            "lighting2d":{"maximum_lights":8,"maximum_occluders":32,"maximum_edges":128,"active_lights":0,"active_occluders":0,"active_edges":0,"shadow_algorithm":"hard XY segment visibility or fixed8-tap source-disc visibility","normal_maps":"linear tangent-space atlas; +Y points against increasing V; explicit height","soft_shadow_taps":8,"receiver_contract":"opted-in sprites and tilemaps; linear base color lit, emission unlit","uniform_bytes":0},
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
        value["shadow_enabled"] = self.shadows.into();
        value["shadows"] = self.shadow_receipt();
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
    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }
    pub fn select(&mut self, id: &str) {
        self.selected = id.to_owned();
    }
    pub fn set_grid(&mut self, enabled: bool) {
        self.grid = enabled;
    }
    pub fn set_gizmos(&mut self, enabled: bool) {
        self.gizmos = enabled;
    }
    pub fn camera_json(&self) -> String {
        self.camera.json()
    }
    /// Whether the active presentation camera uses the flat world-XY contract.
    /// A general 3D orthographic camera is not a 2D pointer plane.
    pub fn is_camera_2d(&self) -> bool {
        self.camera.flat_2d
    }
    /// Bounded world-to-canvas debug projection. Returned X/Y are normalized
    /// Typed projection of world points to surface-normalized top-left coordinates;
    /// Z is clip depth. `None` means behind or depth-clipped.
    /// This observes the render camera only and never reads or writes gameplay.
    pub fn project_world_points_slice(
        &self,
        points: &[[f64; 3]],
    ) -> Result<Vec<Option<[f32; 3]>>, RenderError> {
        let mut projected = self
            .effective_camera()
            .project_points_slice(self.aspect(), points)
            .map_err(error)?;
        let pixel = self.pixel_state();
        if pixel.is_none()
            && self.primary_resolution().viewport == [0, 0, self.config.width, self.config.height]
        {
            return Ok(projected);
        }
        let [x, y, width, height] = self.primary_resolution().viewport;
        let compose = self.primary_compensation();
        for point in projected.iter_mut().flatten() {
            let [sx, sy] = if let Some((_, fit)) = &pixel {
                fit.surface_coordinate(
                    [self.config.width, self.config.height],
                    [f64::from(point[0]), f64::from(point[1])],
                    compose,
                )
            } else {
                [
                    (x as f64 + f64::from(point[0]) * width as f64) / self.config.width as f64,
                    (y as f64 + f64::from(point[1]) * height as f64) / self.config.height as f64,
                ]
            };
            point[0] = sx as f32;
            point[1] = sy as f32;
        }
        Ok(projected)
    }
    /// Project world points through the current camera into normalized surface
    /// top-left coordinates; Z is clip depth. Null means behind or depth-clipped.
    /// This observes the render camera only and never reads or writes gameplay.
    pub fn project_world_points(&self, json: &str) -> Result<String, RenderError> {
        if json.len() > 128 * 1024 {
            return Err(error("Point projection request exceeds 128 KiB"));
        }
        let input: Vec<[f64; 3]> = serde_json::from_str(json).map_err(error)?;
        let projected = self
            .effective_camera()
            .project_points_slice(self.aspect(), &input)
            .map_err(error)?;
        let pixel = self.pixel_state();
        if pixel.is_none()
            && self.primary_resolution().viewport == [0, 0, self.config.width, self.config.height]
        {
            return serde_json::to_string(&projected).map_err(error);
        }
        let [x, y, width, height] = self.primary_resolution().viewport;
        let compose = self.primary_compensation();
        let remapped: Vec<Option<[f64; 3]>> = projected
            .into_iter()
            .map(|point| {
                point.map(|[px, py, pz]| {
                    let (px, py) = (f64::from(px), f64::from(py));
                    let [sx, sy] = if let Some((_, fit)) = &pixel {
                        // The target frame, including overscan, to the displayed surface.
                        fit.surface_coordinate(
                            [self.config.width, self.config.height],
                            [px, py],
                            compose,
                        )
                    } else {
                        [
                            (x as f64 + px * width as f64) / self.config.width as f64,
                            (y as f64 + py * height as f64) / self.config.height as f64,
                        ]
                    };
                    [sx, sy, f64::from(pz)]
                })
            })
            .collect();
        serde_json::to_string(&remapped).map_err(error)
    }
    pub fn set_camera(&mut self, json: &str) -> Result<(), RenderError> {
        self.camera = Camera::parse(json).map_err(error)?;
        self.update_camera();
        Ok(())
    }
    pub fn set_projection(&mut self, projection: &str) -> Result<(), RenderError> {
        self.camera.perspective = match projection {
            "perspective" => true,
            "orthographic" => false,
            "2d" => false,
            _ => return Err(error("Projection must be perspective, orthographic, or 2d")),
        };
        self.camera.flat_2d = projection == "2d";
        if self.camera.flat_2d {
            self.camera.yaw = 0.;
            self.camera.pitch = 0.;
        }
        self.update_camera();
        Ok(())
    }
    pub fn orbit(&mut self, dx: f32, dy: f32) -> Result<(), RenderError> {
        finite_pair(dx, dy)?;
        if self.camera.flat_2d {
            return Ok(());
        }
        self.camera.yaw = (self.camera.yaw + dx).rem_euclid(std::f32::consts::TAU);
        self.camera.pitch = (self.camera.pitch + dy).clamp(-1.54, 1.54);
        self.update_camera();
        Ok(())
    }
    /// Flat XY camera; height is the visible world-space vertical span.
    pub fn set_camera_2d(
        &mut self,
        center_x: f32,
        center_y: f32,
        height: f32,
    ) -> Result<(), RenderError> {
        finite_pair(center_x, center_y)?;
        if center_x.abs() > 100_000.
            || center_y.abs() > 100_000.
            || !height.is_finite()
            || !(0.1..=4000.).contains(&height)
        {
            return Err(error(
                "2D camera center or height is outside supported bounds",
            ));
        }
        self.camera = Camera {
            target: Vec3::new(center_x, center_y, 0.),
            yaw: 0.,
            pitch: 0.,
            perspective: false,
            flat_2d: true,
            ortho_height: height,
            ..Camera::default()
        };
        self.update_camera();
        Ok(())
    }
    /// Normalized canvas coordinates have top-left origin. Intersect the world XY plane at Z.
    pub fn screen_to_world_2d(&self, nx: f32, ny: f32, z: f32) -> Result<String, RenderError> {
        finite_pair(nx, ny)?;
        if !z.is_finite() || z.abs() > 100_000. {
            return Err(error("2D plane Z must be finite and bounded"));
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return Ok("null".into());
        };
        let (origin, direction) = self.effective_camera().ray(self.aspect(), nx, ny);
        if direction.z.abs() < 1e-7 {
            return Err(error("Camera ray is parallel to the requested XY plane"));
        }
        let distance = (z - origin.z) / direction.z;
        if distance < 0. {
            return Err(error("XY plane is behind the camera"));
        }
        Ok(serde_json::json!((origin + direction * distance).to_array()).to_string())
    }
    pub fn pan(&mut self, dx: f32, dy: f32) -> Result<(), RenderError> {
        finite_pair(dx, dy)?;
        self.camera
            .pan(dx.clamp(-2., 2.), dy.clamp(-2., 2.), self.aspect());
        self.camera.target = self
            .camera
            .target
            .clamp(Vec3::splat(-100_000.), Vec3::splat(100_000.));
        self.update_camera();
        Ok(())
    }
    pub fn zoom(&mut self, delta: f32) -> Result<(), RenderError> {
        if !delta.is_finite() {
            return Err(error("Zoom delta must be finite"));
        }
        let factor = delta.clamp(-2., 2.).exp();
        self.camera.distance = (self.camera.distance * factor).clamp(0.1, 1800.);
        self.camera.ortho_height = (self.camera.ortho_height * factor).clamp(0.1, 4000.);
        self.update_camera();
        Ok(())
    }
    pub fn frame_bounds(&mut self, min_json: &str, max_json: &str) -> Result<(), RenderError> {
        let min = parse_vector(min_json)?;
        let max = parse_vector(max_json)?;
        if min.cmpgt(max).any() {
            return Err(error("Bounds minimum exceeds maximum"));
        }
        self.camera.frame(min, max, self.aspect());
        self.update_camera();
        Ok(())
    }
    pub fn frame_scene(
        &mut self,
        entities: &[RenderEntity],
        follow_camera: Option<engine_features::FollowCameraView>,
    ) {
        if self.set_scene_camera(entities, follow_camera) {
            return;
        }
        if entities
            .iter()
            .any(|e| e.active && (e.sprite.is_some() || e.tilemap.is_some()))
            && !entities.iter().any(|e| {
                e.active
                    && (e.mesh_id.is_some()
                        || e.procedural_mesh.is_some()
                        || ["box", "sphere", "capsule", "cylinder", "ring"]
                            .contains(&e.kind.as_str()))
            })
        {
            self.camera.perspective = false;
            self.camera.flat_2d = true;
            self.camera.yaw = 0.;
            self.camera.pitch = 0.;
        } else if self.camera.flat_2d {
            self.camera = Camera::default();
        }
        let (min, max) = self.scene_bounds(entities);
        self.camera.frame(min, max, self.aspect());
        self.update_camera();
    }
    /// Follow an already sampled camera without observing authoritative world state.
    pub fn set_scene_camera(
        &mut self,
        entities: &[RenderEntity],
        follow_camera: Option<engine_features::FollowCameraView>,
    ) -> bool {
        if let Ok(config) = self.selected_render_config(entities)
            && let Ok(key) = self.scene_allocation_key(&config, entities)
        {
            let mut cache = self.render_cache.borrow_mut();
            if cache.prepared.iter().any(|prepared| prepared.key == key) {
                cache.presentation_config = config.as_ref().clone();
                self.active_view_size =
                    post::resolved(&config, [self.config.width, self.config.height]).internal;
            }
        }
        if let Some(view) = follow_camera {
            self.apply_follow_view(view);
            true
        } else {
            self.apply_scene_camera(entities)
        }
    }

    /// The host resolves hierarchy membership; the renderer receives presentation only.
    pub fn frame_entity(&mut self, entity: &RenderEntity, descendants: &[RenderEntity]) -> bool {
        let (min, max) = if descendants.iter().any(|e| self.bounds(e).is_some()) {
            self.scene_bounds(descendants)
        } else {
            let position = Vec3::from_array(entity.translation);
            (position - Vec3::ONE, position + Vec3::ONE)
        };
        self.camera.frame(min, max, self.aspect());
        self.update_camera();
        true
    }
    /// Tight world-space mesh bounds for the current deformed pose. Read-only; no ticking.
    pub fn entity_bounds_json(
        &self,
        entities: &[RenderEntity],
        id: &str,
    ) -> Result<String, RenderError> {
        let entities = self.snapped_for_queries(entities);
        let entity = entities
            .iter()
            .find(|e| e.id == id)
            .ok_or_else(|| error("Unknown entity"))?;
        let has_vertex = entity.surface.as_ref().is_some_and(|surface| {
            self.programs
                .borrow()
                .programs
                .get(&surface.program)
                .is_some_and(|p| p.source.vertex.is_some())
        });
        let bounds = if has_vertex {
            let (min, max) = self
                .bounds(entity)
                .ok_or_else(|| error("No vertex program bounds"))?;
            let matrix = entity_matrix(entity);
            skin::bounds(
                corners(min, max)
                    .into_iter()
                    .map(|p| matrix.transform_point3(p)),
            )
        } else if let Some(source) = &entity.procedural_mesh {
            source.validate().map_err(error)?;
            let matrix = entity_matrix(entity);
            skin::bounds(
                source
                    .vertices
                    .iter()
                    .map(|v| matrix.transform_point3(Vec3::from_array(v.position))),
            )
        } else if entity.mesh_id.is_some() {
            self.mesh_bounds(entity).map_err(error)?
        } else if let Some((min, max)) = self.bounds(entity) {
            let matrix = entity_matrix(entity);
            skin::bounds(
                corners(min, max)
                    .into_iter()
                    .map(|p| matrix.transform_point3(p)),
            )
        } else {
            return Ok("null".into());
        };
        Ok(bounds
            .map(|(min, max)| {
                serde_json::json!({
                    "min": min.to_array(),
                    "max": max.to_array(),
                    "space": "world",
                    "deformed": entity.skin.is_some()
                        || entity.sprite_skin.is_some()
                        || entity.morph_weights.is_some()
                })
            })
            .unwrap_or(serde_json::Value::Null)
            .to_string())
    }
    /// Read-only camera ray for a normalized viewport coordinate. Hosts sample
    /// it at their input boundary; replay retains the resulting device observation.
    pub fn pointer_ray(
        &self,
        nx: f32,
        ny: f32,
    ) -> Result<Option<engine_features::PointerRay>, RenderError> {
        finite_pair(nx, ny)?;
        if !(0. ..1.).contains(&nx) || !(0. ..1.).contains(&ny) {
            return Ok(None);
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return Ok(None);
        };
        let (origin, direction) = self.effective_camera().ray(self.aspect(), nx, ny);
        let ray = engine_features::PointerRay {
            origin: origin.to_array(),
            direction: direction.to_array(),
        };
        ray.validate().map_err(error)?;
        Ok(Some(ray))
    }
    pub fn ground_point(&self, nx: f32, ny: f32, plane_y: f32) -> Result<String, RenderError> {
        finite_pair(nx, ny)?;
        if !plane_y.is_finite() {
            return Err(error("Ground plane must be finite"));
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return Ok("null".into());
        };
        let (origin, direction) = self.effective_camera().ray(self.aspect(), nx, ny);
        if direction.y.abs() < 1e-6 {
            return Ok("null".into());
        }
        let distance = (plane_y - origin.y) / direction.y;
        if distance < 0.0 {
            return Ok("null".into());
        }
        Ok(serde_json::json!((origin + direction * distance).to_array()).to_string())
    }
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
        if total + prepared.source_bytes > 128 * 1024 * 1024 {
            return Err(error(
                "Renderer asset cache exceeds 128 MiB of source GLB data; remove unused meshes first",
            ));
        }
        let PreparedMesh {
            source_bytes,
            parsed,
            linear_images,
            bounds,
        } = prepared;
        let texture_bytes: usize = parsed.images.values().map(|image| image.bytes() * 2).sum();
        self.check_texture_budget(texture_bytes, parsed.textures.len())?;
        if parsed.images.values().any(|image| {
            image.levels[0].width > self.max_dimension
                || image.levels[0].height > self.max_dimension
        }) {
            return Err(error(
                "GLB texture exceeds this adapter's maximum dimension",
            ));
        }
        let vertices: usize = parsed.primitives.iter().map(|p| p.vertices.len()).sum();
        let indices: usize = parsed.primitives.iter().map(|p| p.indices.len()).sum();
        let current_parts: usize = self.assets.values().map(|a| a.parts.len()).sum();
        if current_parts.saturating_add(parsed.primitives.len()) > 8192 {
            return Err(error(
                "Mesh cache including staged import exceeds 8,192 primitive parts",
            ));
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
                part.morph_weights.capacity() * std::mem::size_of::<f32>()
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
        let resident_bytes = vertices * std::mem::size_of::<Vertex>() * 2
            + indices * 8
            + metadata_bytes
            + morph_bytes;
        let prior_resident: usize = self.assets.values().map(|a| a.resident_bytes).sum();
        if resident_bytes + prior_resident > 128 * 1024 * 1024 {
            return Err(error(
                "Renderer mesh cache exceeds 128 MiB of resident CPU/GPU geometry; remove unused meshes first",
            ));
        }
        let metadata = serde_json::json!({
            "asset_id":asset_id, "node_selection":!parsed.nodes.is_empty(),
            "skins":parsed.skins.len(), "animated":parsed.animated, "character":!parsed.skins.is_empty(),
            "bounds_min":parsed.min.to_array(), "bounds_max":parsed.max.to_array(),
            "primitives":parsed.primitives.len(), "vertices":vertices, "triangles":indices/3,
            "textures":parsed.textures.len(), "images":parsed.images.len(),
            "texture_gpu_bytes":texture_bytes, "warnings":parsed.warnings
        }).to_string();
        self.pending_upload = Some(upload::PendingUpload::mesh(
            asset_id,
            metadata,
            parsed,
            linear_images,
            bounds,
            source_bytes,
            resident_bytes,
            texture_bytes,
        ));
        Ok(())
    }
    /// Device-cache observation only. No simulation, decoding or allocation.
    pub fn has_render_asset(&self, kind: &str, id: &str) -> Result<bool, RenderError> {
        match kind {
            "mesh" => Ok(self.assets.contains_key(id)),
            "texture" => Ok(self.textures.contains_key(id)),
            "material_program" => Ok(self.programs.borrow().programs.contains_key(id)),
            "instance_table" => Ok(self.instance_tables.contains_key(id)),
            _ => Err(error("Unknown render asset kind")),
        }
    }
    /// Import one PNG/JPEG image in color and data representations. Replacement is atomic.
    pub fn import_texture(&mut self, asset_id: &str, bytes: &[u8]) -> Result<String, RenderError> {
        self.import_prepared_texture(asset_id, PreparedTexture::decode(bytes).map_err(error)?)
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
        let image = &prepared.image;
        self.check_texture_budget(image.bytes() * 2, 3)?;
        let first = &image.levels[0];
        if first.width > self.max_dimension || first.height > self.max_dimension {
            return Err(error("Texture exceeds this adapter's maximum dimension"));
        }
        let metadata = serde_json::json!({"asset_id":asset_id,"width":first.width,"height":first.height,"mip_levels":image.levels.len(),"gpu_bytes":image.bytes() * 2,"color_space":"sRGB color + linear data copies","has_alpha":image.has_alpha,"warnings":[]}).to_string();
        self.pending_upload = Some(upload::PendingUpload::texture(asset_id, metadata, prepared));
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
        self.skin_pool.clear();
        self.morph_pool.clear();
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
        self.assets.retain(|id, _| references.meshes.contains(id));
        self.textures
            .retain(|id, _| references.textures.contains(id));
        Ok(())
    }
    pub fn retain_render_assets(&mut self, references_json: &str) -> Result<(), RenderError> {
        if references_json.len() > 1024 * 1024 {
            return Err(error("Asset references exceed 1 MiB"));
        }
        let references: RenderAssetRefs = serde_json::from_str(references_json).map_err(error)?;
        self.retain_render_asset_refs(&references)
    }
    pub fn remove_texture(&mut self, asset_id: &str) {
        self.materials.clear();
        self.textures.remove(asset_id);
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
        self.instance_sets.retain(|_, c| c.mesh != asset_id);
        self.materials.clear();
        self.assets.remove(asset_id);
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
    /// Canvas coordinates are normalized [0,1], origin top left. Equal-distance ties sort by entity ID.
    pub fn pick(&self, entities: &[RenderEntity], nx: f32, ny: f32) -> String {
        if !nx.is_finite() || !ny.is_finite() {
            return String::new();
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return String::new();
        };
        let (origin, direction) = self.effective_camera().ray(self.aspect(), nx, ny);
        // Picking sees the geometry the primary view draws, pixel snap included.
        let entities = self.snapped_for_queries(entities);
        self.pick_ray(&entities, origin, direction, self.raster_observer_camera())
    }
    /// Normalized top-left coordinates within a named view, independently of
    /// its optional screen overlay. Producer filtering and LOD match that view.
    pub fn pick_view(
        &self,
        entities: &[RenderEntity],
        name: &str,
        nx: f32,
        ny: f32,
    ) -> Result<String, RenderError> {
        if !nx.is_finite() || !ny.is_finite() {
            return Err(error("View coordinates must be finite"));
        }
        let config = self.selected_render_config(entities)?;
        let view = config
            .views
            .iter()
            .find(|v| v.id == name)
            .ok_or_else(|| error("Unknown named view"))?;
        if !self.render_pipeline_ready(entities) {
            return Err(error("Named view pipeline is not admitted"));
        }
        if !(0.0..1.0).contains(&nx) || !(0.0..1.0).contains(&ny) {
            return Ok(String::new());
        }
        let camera =
            Camera::parse(&serde_json::to_string(&view.camera).map_err(error)?).map_err(error)?;
        let (origin, direction) = camera.ray(view.size[0] as f32 / view.size[1] as f32, nx, ny);
        let source: Vec<_> = entities
            .iter()
            .filter(|e| e.view_texture.is_none())
            .cloned()
            .collect();
        Ok(self.pick_ray(&source, origin, direction, camera))
    }
    fn pick_ray(
        &self,
        entities: &[RenderEntity],
        origin: Vec3,
        direction: Vec3,
        camera: Camera,
    ) -> String {
        if entities
            .iter()
            .any(|e| e.active && (e.sprite.is_some() || e.tilemap.is_some()))
            && let Ok(quads) = sprites::quads(entities)
            && let Some(id) = sprites::pick(&quads, origin, direction)
        {
            return id.to_owned();
        }
        let eye = camera.eye();
        let mut best: (f32, &str) = (f32::INFINITY, "");
        for authored in entities {
            let selected_owned;
            let entity = if authored.mesh_lod.is_some() {
                let mut selected = self.mesh_level_selection_at(authored, camera);
                let idx = if selected.len() == 2 && selected[0].1 >= 0.5 {
                    1
                } else {
                    0
                };
                selected_owned = selected.swap_remove(idx).0;
                &selected_owned
            } else {
                authored
            };
            if !entity.active {
                continue;
            }
            let world = entity_matrix(entity);
            if !entity
                .lod
                .as_ref()
                .is_none_or(|lod| lod.visible_at(eye.distance(world.transform_point3(Vec3::ZERO))))
            {
                continue;
            }
            let inverse = world.inverse();
            let o = inverse.transform_point3(origin);
            let d = inverse.transform_vector3(direction);
            let distance = if entity.instance_set.is_some() || entity.instance_burst.is_some() {
                self.pick_instance_geometry(entity, origin, direction)
            } else if let Some(asset_id) = &entity.mesh_id {
                self.assets.get(asset_id).and_then(|asset| {
                    let palette = skin::palette(entity, &asset.nodes, &asset.skins).ok()?;
                    asset
                        .parts
                        .iter()
                        .filter(|part| {
                            entity
                                .mesh_node
                                .is_none_or(|node| part.node == Some(node as usize))
                        })
                        .filter_map(|part| {
                            let model = self.part_model(entity, part);
                            let sampled = morph::vertices(
                                &part.cpu_vertices,
                                &part.morph_targets,
                                &part.morph_weights,
                                entity.morph_weights.as_deref(),
                            )
                            .ok()?;
                            if palette.is_none() && matches!(sampled, std::borrow::Cow::Borrowed(_))
                            {
                                let inv_part = model.inverse();
                                if inv_part.is_finite() {
                                    let lo = inv_part.transform_point3(origin);
                                    let ld = inv_part.transform_vector3(direction);
                                    ray_bounds(lo, ld, part.local_bounds.0, part.local_bounds.1)?;
                                    return part
                                        .triangles
                                        .as_chunks::<3>()
                                        .0
                                        .iter()
                                        .filter_map(|t| {
                                            skin::ray_triangle(
                                                lo,
                                                ld,
                                                Vec3::from_array(
                                                    part.cpu_vertices[t[0] as usize].position,
                                                ),
                                                Vec3::from_array(
                                                    part.cpu_vertices[t[1] as usize].position,
                                                ),
                                                Vec3::from_array(
                                                    part.cpu_vertices[t[2] as usize].position,
                                                ),
                                            )
                                        })
                                        .min_by(f32::total_cmp);
                                }
                            }
                            let points = skin::positions(&sampled, palette.as_ref(), model).ok()?;
                            let (min, max) = skin::bounds(points.iter().copied())?;
                            ray_bounds(origin, direction, min, max)?;
                            part.triangles
                                .as_chunks::<3>()
                                .0
                                .iter()
                                .filter_map(|t| {
                                    skin::ray_triangle(
                                        origin,
                                        direction,
                                        points[t[0] as usize],
                                        points[t[1] as usize],
                                        points[t[2] as usize],
                                    )
                                })
                                .min_by(f32::total_cmp)
                        })
                        .min_by(f32::total_cmp)
                })
            } else if let Some(source) = &entity.procedural_mesh {
                source.validate().ok().and_then(|()| {
                    source
                        .indices
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .filter_map(|t| {
                            skin::ray_triangle(
                                o,
                                d,
                                Vec3::from_array(source.vertices[t[0] as usize].position),
                                Vec3::from_array(source.vertices[t[1] as usize].position),
                                Vec3::from_array(source.vertices[t[2] as usize].position),
                            )
                        })
                        .min_by(f32::total_cmp)
                })
            } else if let Some(source) = &entity.terrain {
                // Picking can precede first draw: generate the same selected tier
                // on CPU rather than falling back to a box or stale cached mesh.
                let distance = eye.distance(world.transform_point3(Vec3::ZERO));
                source.sampled_mesh(distance).ok().and_then(|mesh| {
                    mesh.indices
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .filter_map(|t| {
                            skin::ray_triangle(
                                o,
                                d,
                                Vec3::from_array(mesh.vertices[t[0] as usize].position),
                                Vec3::from_array(mesh.vertices[t[1] as usize].position),
                                Vec3::from_array(mesh.vertices[t[2] as usize].position),
                            )
                        })
                        .min_by(f32::total_cmp)
                })
            } else if let Some(kind) = CurvedKind::parse(&entity.kind) {
                let geometry = &self.curved[kind as usize];
                geometry
                    .triangles
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .filter_map(|t| {
                        skin::ray_triangle(
                            o,
                            d,
                            Vec3::from_array(geometry.cpu_vertices[t[0] as usize].position),
                            Vec3::from_array(geometry.cpu_vertices[t[1] as usize].position),
                            Vec3::from_array(geometry.cpu_vertices[t[2] as usize].position),
                        )
                    })
                    .min_by(f32::total_cmp)
            } else if entity.kind == "sphere" {
                ray_sphere(o, d)
            } else if entity.kind == "box" {
                ray_bounds(o, d, Vec3::splat(-0.5), Vec3::splat(0.5))
            } else {
                None
            };
            if let Some(distance) = distance
                && (distance < best.0 || (distance == best.0 && authored.id.as_str() < best.1))
            {
                best = (distance, authored.id.as_str());
            }
        }
        best.1.to_owned()
    }
    pub fn gizmo_hit(&self, entities: &[RenderEntity], nx: f32, ny: f32) -> String {
        if !self.gizmos || !nx.is_finite() || !ny.is_finite() {
            return String::new();
        }
        let Some([nx, ny]) = self.primary_coordinate(nx, ny) else {
            return String::new();
        };
        let Some(entity) = entities.iter().find(|e| e.id == self.selected) else {
            return String::new();
        };
        let origin = Vec3::from_array(entity.translation);
        let scale = self.gizmo_scale(origin);
        let pointer = Vec2::new(nx, ny);
        let mut best = (0.018, String::new());
        for (name, axis) in [("x", Vec3::X), ("y", Vec3::Y), ("z", Vec3::Z)] {
            let Some(a) = self.project(origin + axis * scale * 0.16) else {
                continue;
            };
            let Some(b) = self.project(origin + axis * scale) else {
                continue;
            };
            let delta = b - a;
            let t = ((pointer - a).dot(delta) / delta.length_squared().max(1e-10)).clamp(0., 1.);
            let distance = ((pointer - (a + delta * t)) * Vec2::new(self.aspect(), 1.0)).length();
            if distance < best.0 {
                best = (distance, name.into());
            }
        }
        best.1
    }
    /// World-space axis translation from two normalized canvas points; caller owns scene transactions/snapping.
    pub fn axis_drag(
        &self,
        entities: &[RenderEntity],
        axis: &str,
        start_x: f32,
        start_y: f32,
        end_x: f32,
        end_y: f32,
    ) -> Result<String, RenderError> {
        finite_pair(start_x, start_y)?;
        finite_pair(end_x, end_y)?;
        let [start_x, start_y] = self
            .primary_coordinate(start_x, start_y)
            .ok_or_else(|| error("Drag starts outside the world viewport"))?;
        let [end_x, end_y] = self
            .primary_coordinate(end_x, end_y)
            .ok_or_else(|| error("Drag ends outside the world viewport"))?;
        let axis = match axis {
            "x" => Vec3::X,
            "y" => Vec3::Y,
            "z" => Vec3::Z,
            _ => return Err(error("Gizmo axis must be x, y, or z")),
        };
        let entity = entities
            .iter()
            .find(|e| e.id == self.selected)
            .ok_or_else(|| error("No selected entity"))?;
        let origin = Vec3::from_array(entity.translation);
        let measure = |nx, ny| {
            let (ro, rd) = self.effective_camera().ray(self.aspect(), nx, ny);
            let b = axis.dot(rd);
            let denom = 1. - b * b;
            if denom < 0.0001 {
                None
            } else {
                let diff = ro - origin;
                Some((axis.dot(diff) - b * rd.dot(diff)) / denom)
            }
        };
        let distance = match (measure(start_x, start_y), measure(end_x, end_y)) {
            (Some(a), Some(b)) => b - a,
            _ => 0.,
        };
        Ok(serde_json::json!((axis * distance.clamp(-100_000., 100_000.)).to_array()).to_string())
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
    fn quad_texture(&self, batch: &sprites::QuadBatch<'_>) -> &wgpu::BindGroup {
        match batch.texture {
            Some(id) if batch.linear => &self.textures.get(id).unwrap().sprite_linear,
            Some(id) => &self.textures.get(id).unwrap().sprite_nearest,
            None => &self.white_sprite,
        }
    }

    fn draw_mesh_batch(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        soft: bool,
        weighted: Option<oit::Phase>,
    ) {
        let mut state = BatchPassState::default();
        pass.set_bind_group(0, &self.camera_group, &[]);
        pass.set_bind_group(1, &self.shadow_group, &[]);
        self.draw_mesh_batch_stateful(pass, batch, soft, weighted, &mut state);
    }

    fn draw_mesh_batch_stateful(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        soft: bool,
        weighted: Option<oit::Phase>,
        state: &mut BatchPassState,
    ) {
        if state.program != Some(batch.material.program) {
            if let Some(id) = batch.material.program {
                let programs = self.programs.borrow();
                let program = programs.programs.by_id(id).surface();
                let pipelines = if self.active_hdr {
                    program.hdr.as_ref().unwrap_or(&program.ldr)
                } else {
                    &program.ldr
                };
                pass.set_pipeline(if let Some(phase) = weighted {
                    program.oit.as_ref().unwrap().get(phase)
                } else if soft {
                    &program.soft_depth
                } else if batch.blended {
                    &pipelines.blend
                } else {
                    &pipelines.opaque
                });
            } else {
                pass.set_pipeline(if let Some(phase) = weighted {
                    self.oit.as_ref().unwrap().mesh.get(phase)
                } else if soft {
                    &self.scene_pipelines().soft_depth
                } else if batch.blended {
                    &self.scene_pipelines().blend
                } else {
                    &self.scene_pipelines().opaque
                });
            }
            state.program = Some(batch.material.program);
        }
        self.draw_geometry_batch_stateful(pass, batch, false, state);
    }

    fn draw_outline_batch_stateful(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        normals: bool,
        state: &mut BatchPassState,
    ) {
        if state.program != Some(batch.material.program) {
            if let Some(id) = batch.material.program {
                let programs = self.programs.borrow();
                let surface = programs.programs.by_id(id).surface();
                pass.set_pipeline(if normals {
                    &surface.outline_normals
                } else {
                    &surface.outline_depth
                });
            } else {
                let scene = self.scene_pipelines();
                pass.set_pipeline(if normals {
                    &scene.outline_normals
                } else {
                    &scene.outline_depth
                });
            }
            state.program = Some(batch.material.program);
        }
        self.draw_geometry_batch_stateful(pass, batch, false, state);
    }

    /// Color and all shadow passes bind the same immutable vertex sample,
    /// material and palette. A caller selects only its pipeline and camera.
    fn draw_geometry_batch_stateful(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        shadow: bool,
        state: &mut BatchPassState,
    ) {
        if shadow && state.program != Some(batch.material.program) {
            if let Some(id) = batch.material.program {
                pass.set_pipeline(&self.programs.borrow().programs.by_id(id).surface().shadow);
            } else {
                pass.set_pipeline(&self.shadow_pipeline);
            }
            state.program = Some(batch.material.program);
        }
        if state.material_slot != Some(batch.material_slot) {
            pass.set_bind_group(2, &self.materials.binding(batch.material_slot).group, &[]);
            state.material_slot = Some(batch.material_slot);
        }
        if state.skin != Some(batch.skin) {
            pass.set_bind_group(
                3,
                &batch
                    .skin
                    .map(|i| &self.skin_pool[i])
                    .unwrap_or(&self.identity_skin)
                    .group,
                &[],
            );
            state.skin = Some(batch.skin);
        }
        if let Some(static_buf) = batch.static_instances.as_ref() {
            pass.set_vertex_buffer(1, static_buf.slice(..));
            state.dynamic_instances_bound = false;
        } else if !state.dynamic_instances_bound {
            pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
            state.dynamic_instances_bound = true;
        }
        let mesh = self.geometry(&batch.geometry);
        if state.geometry != Some(batch.geometry) {
            pass.set_vertex_buffer(0, self.vertex_buffer(&batch.geometry).slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            state.geometry = Some(batch.geometry);
        }
        pass.draw_indexed(0..mesh.count, 0, batch.start..batch.end);
    }

    fn check_texture_budget(&self, additional: usize, bindings: usize) -> Result<(), RenderError> {
        // Include replaced entries: old resources stay alive until the new import is complete.
        let current: usize = self.textures.values().map(|a| a.bytes).sum::<usize>()
            + self.assets.values().map(|a| a.texture_bytes).sum::<usize>();
        if additional.saturating_add(current) > texture::MAX_TEXTURE_CACHE_BYTES {
            return Err(error(
                "Texture GPU cache including staged replacement exceeds 128 MiB; remove unused assets first",
            ));
        }
        let current_bindings = self.textures.len() * 3
            + self
                .assets
                .values()
                .map(|a| a.textures.len())
                .sum::<usize>();
        if bindings.saturating_add(current_bindings) > 2048 {
            return Err(error(
                "Texture cache including staged import exceeds 2,048 material bindings",
            ));
        }
        Ok(())
    }
    fn external_texture(&self, id: Option<&str>) -> Result<TextureKey, RenderError> {
        match id {
            Some(id) => match self.textures.get_id(id) {
                Some(handle) => Ok(TextureKey::External(handle)),
                None => Err(texture_not_loaded_error(id)),
            },
            None => Ok(TextureKey::White),
        }
    }
    fn texture_maps(&self, key: TextureKey) -> &GpuTexture {
        match key {
            TextureKey::White => &self.white_texture,
            TextureKey::External(id) => &self.textures.by_id(id).maps,
            TextureKey::Embedded(id, index) => &self.assets.by_id(id).textures[&index],
            TextureKey::View(id) => &self.view_textures[id.0 as usize].1,
        }
    }
    fn admit_materials(&mut self, used: &FastSet<MaterialKey>) -> Result<(), RenderError> {
        if used.len() > 2048 {
            return Err(error("Draw exceeds 2,048 distinct material bindings"));
        }
        // Warm static views (including repeated secondary views) need neither a
        // retirement scan nor any pool work when every required key is already live.
        if self.materials.len() == used.len()
            && used.iter().all(|key| self.materials.contains_key(key))
        {
            return Ok(());
        }
        // All views submit before the next view updates buffers. Only absent keys
        // can donate a slot: live materials must never alias mutable uniforms.
        // Leftovers are dropped before returning so historical keys are never retained.
        let mut retired = std::mem::take(&mut self.retired_materials);
        retired.retire_unused(&mut self.materials, used);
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
            let values = key.parameters.map(f32::from_bits);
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
            let environment_map = self.texture_maps(key.environment_texture);
            let lightmap = self.texture_maps(key.lightmap_texture);
            let binding = material_gpu::bind(
                &self.device,
                &self.material_layout,
                maps,
                material_gpu::Parameters {
                    emissive_normal: values[..4].try_into().unwrap(),
                    alpha: values[4..8].try_into().unwrap(),
                    occlusion: values[8..12].try_into().unwrap(),
                    transforms: std::array::from_fn(|i| {
                        values[12 + i * 8..20 + i * 8].try_into().unwrap()
                    }),
                },
                program_maps,
                std::array::from_fn(|slot| {
                    std::array::from_fn(|channel| {
                        f32::from_bits(key.program_parameters[slot * 4 + channel])
                    })
                }),
                material_gpu::ToonBinding {
                    palette: &self.texture_maps(key.toon_palette).srgb,
                    parameters: key.toon_parameters.map(f32::from_bits),
                },
                material_gpu::EnvironmentBinding {
                    maps: [
                        (&environment_map.srgb, &self.environment_sampler),
                        (&lightmap.srgb, &lightmap.sampler),
                    ],
                    parameters: key.environment_parameters.map(f32::from_bits),
                },
            );
            self.material_binding_creations = self.material_binding_creations.saturating_add(1);
            self.material_uniform_upload_bytes = self
                .material_uniform_upload_bytes
                .saturating_add(672 + (toon::PARAMETER_COUNT * 4) as u64);
            self.materials.insert(key, binding);
        }
        retired.clear();
        self.retired_materials = retired;
        Ok(())
    }
    fn validate_environment(&self, entities: &[RenderEntity]) -> Result<(), RenderError> {
        let presence = EntityPresence::scan(entities);
        self.validate_environment_cached(entities, presence, None)
    }
    fn validate_environment_cached(
        &self,
        entities: &[RenderEntity],
        presence: EntityPresence,
        mut surface_cache: Option<&mut FastMap<usize, ResolvedProgram>>,
    ) -> Result<(), RenderError> {
        if presence.environment {
            environment::frame(entities).map_err(error)?;
        }
        if presence.outline {
            outline::requirements(entities, false).map_err(error)?;
        }
        if !presence.surface && !presence.toon && !presence.environment {
            return Ok(());
        }
        for e in entities {
            if e.surface.is_some() && e.gpu_particle_emitter.is_some() {
                return Err(error("Compute particle surface programs are unsupported"));
            }
            if let Some(surface) = e.surface.as_deref() {
                let resolved =
                    self.resolve_program(surface, engine_assets::ProgramDomain::Surface)?;
                if let Some(cache) = surface_cache.as_deref_mut() {
                    cache.insert(
                        surface as *const engine_model::SurfaceDefinition as usize,
                        resolved,
                    );
                }
            }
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
            let vertex_program = e.surface.as_ref().is_some_and(|surface| {
                self.programs
                    .borrow()
                    .programs
                    .get(&surface.program)
                    .is_some_and(|p| p.source.vertex.is_some())
            });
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
        Ok(())
    }
    fn attach_environment(
        &self,
        mut key: MaterialKey,
        entity: &RenderEntity,
        selected: Option<environment::Selection<'_>>,
    ) -> Result<MaterialKey, RenderError> {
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
            let image = &self.textures.get(selected.texture).unwrap().environment;
            for i in 0..9 {
                values[i * 4..i * 4 + 4].copy_from_slice(&image.coefficients[i]);
            }
            values[3] = 1.; // Presence is distinct from intensity zero.
            values[36..40].copy_from_slice(&[
                selected.intensity,
                selected.rotation.cos(),
                selected.rotation.sin(),
                image.max_mip,
            ]);
        }
        if let Some(map) = &entity.lightmap {
            key.lightmap_texture = self.external_texture(Some(&map.texture))?;
            values[40] = 1.;
            values[41] = map.intensity;
            let t = &map.transform;
            values[44..52].copy_from_slice(&[
                t.offset[0],
                t.offset[1],
                t.scale[0],
                t.scale[1],
                t.rotation.cos(),
                t.rotation.sin(),
                t.tex_coord as f32,
                0.,
            ]);
        }
        key.environment_parameters = values.map(f32::to_bits);
        Ok(key)
    }
    fn attach_surface(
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
        surface.validate().map_err(error)?;
        let programs = self.programs.borrow();
        let (program_id, program) =
            programs
                .programs
                .get_with_id(&surface.program)
                .ok_or_else(|| {
                    missing_asset_error("Material program", &surface.program, "is not loaded")
                })?;
        if program.source.domain != domain {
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
        })
    }
    fn validate_program(
        &self,
        surface: &engine_model::SurfaceDefinition,
        domain: engine_assets::ProgramDomain,
    ) -> Result<(), RenderError> {
        self.resolve_program(surface, domain).map(drop)
    }
    fn attach_program(
        &self,
        mut key: MaterialKey,
        surface: Option<&engine_model::SurfaceDefinition>,
        domain: engine_assets::ProgramDomain,
    ) -> Result<MaterialKey, RenderError> {
        let Some(surface) = surface else {
            return Ok(key);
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
        Ok(key)
    }
    fn sprite_material(
        &self,
        surface: Option<&engine_model::SurfaceDefinition>,
        normal_texture: Option<&str>,
    ) -> Result<MaterialKey, RenderError> {
        let mut textures = [TextureKey::White; 5];
        textures[1] = self.external_texture(normal_texture)?;
        self.attach_surface(
            MaterialKey::new(textures, material::Values::default().parameters(false)),
            surface,
        )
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
            source,
            compiled,
            program_gpu::Layouts {
                post: &self.post_passes.effects,
                camera: &self.camera_layout,
                shadows: &self.shadow_layout,
                material: &self.material_layout,
                skin: &self.skin_layout,
                texture: &self.texture_layout,
                soft: &self.soft_layout,
            },
            self.hdr_supported,
            bytes.len(),
            id,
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
    fn authored_material(
        &self,
        e: &RenderEntity,
    ) -> Result<(material::Values, MaterialKey), RenderError> {
        self.authored_part_material(e, None)
    }
    /// Count one emitted toon-shaded draw (entity, GLB part, instance-set or burst part)
    /// whose authored row plus `row_offset` lies past its atlas. Dormant toon settings on
    /// PBR or unlit materials draw no ramp and are not counted.
    fn count_toon_row_clamp(&self, e: &RenderEntity, material_name: Option<&str>) {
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
    /// `authored_material` for a GLB primitive whose material is named `material_name`:
    /// a toon material's `parts` row replaces its `row` for that primitive.
    fn authored_part_material(
        &self,
        e: &RenderEntity,
        material_name: Option<&str>,
    ) -> Result<(material::Values, MaterialKey), RenderError> {
        let features = e.material_features.as_deref();
        let values = features.map(material::Values::authored).unwrap_or_default();
        let textures = [
            self.external_texture(e.color_texture.as_deref())?,
            self.external_texture(features.and_then(|f| f.normal_texture.as_deref()))?,
            self.external_texture(features.and_then(|f| f.metallic_roughness_texture.as_deref()))?,
            self.external_texture(features.and_then(|f| f.emissive_texture.as_deref()))?,
            self.external_texture(features.and_then(|f| f.occlusion_texture.as_deref()))?,
        ];
        let parameters = values.parameters(textures[1] != TextureKey::White);
        let mut key =
            self.attach_surface(MaterialKey::new(textures, parameters), e.surface.as_deref())?;
        self.outline_frame.apply(e, &mut key.parameters);
        if let Some(toon) = features.and_then(|f| f.toon.as_ref()) {
            key.toon_parameters = toon::part_parameters(Some(toon), material_name);
            key.toon_palette = self.external_texture(toon.palette.as_deref())?;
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
                key.program_textures[i] =
                    self.external_texture(texture.map(|t| t.asset.as_str()))?;
                let scale = texture.map_or(1., |t| t.meters_per_repeat.recip());
                let triplanar = texture
                    .is_some_and(|t| t.projection == engine_model::TerrainProjection::Triplanar);
                for (j, v) in [scale, if triplanar { 1. } else { 0. }, 0., 0.]
                    .into_iter()
                    .enumerate()
                {
                    key.program_parameters[i * 4 + j] = v.to_bits();
                }
                for (j, v) in layer.color.into_iter().enumerate() {
                    key.program_parameters[(i + 4) * 4 + j] = v.to_bits();
                }
            }
            key.program_parameters[32] = 1f32.to_bits();
        }
        Ok((values, key))
    }

    /// Physical surface pixels and the admitted primary world's presentation rectangle.
    /// UI continues to use the entire surface independently of this mapping.
    pub fn viewport_mapping_json(&self) -> String {
        let mut value =
            serde_json::to_value(self.primary_resolution()).expect("resolution serializes");
        value["surface"] = serde_json::json!([self.config.width, self.config.height]);
        value["crop_offset_internal"] = serde_json::json!(self.primary_compensation());
        value["camera_snap"] =
            serde_json::to_value(self.camera_snap().1).expect("camera snap serializes");
        if let Some((_, fit)) = self.pixel_state() {
            // Additive: the resolution fields above keep their meaning. `internal` is
            // the visible image and `origin` its top-left surface pixel, floored; a
            // sharp-bilinear fit's exact origin is (surface - internal * scale) / 2. A
            // tap maps to internal texels (surface - exact origin) / scale +
            // crop_offset_internal, plus `overscan` for target texels.
            value["pixel"] = serde_json::json!({
                "k": fit.k, "internal": fit.internal, "overscan": fit.overscan,
                "origin": fit.origin, "residual": self.pixel_snap().1.residual,
                "fit": fit.fit.as_str(), "scale": fit.scale, "snap": self.pixel_snap().1.state,
            });
        }
        value.to_string()
    }
    /// The authored pixel block and this surface's fit; None outside pixel mode.
    fn pixel_state(&self) -> Option<(engine_model::PixelSettings, pixel::PixelFit)> {
        let cache = self.render_cache.borrow();
        let settings = cache.presentation_config.pixel.as_ref()?;
        let fit = pixel::fit([self.config.width, self.config.height], settings);
        Some((settings.clone(), fit))
    }
    /// The primary camera as the pixel compose displays it: the target-sized
    /// projection snapped to the pixel lattice. Public queries read the live camera;
    /// during a draw the projection height is already the target's.
    fn pixel_snap(&self) -> (Camera, camera_snap::PixelSnap) {
        let Some((settings, fit)) = self.pixel_state() else {
            return (
                self.camera,
                camera_snap::PixelSnap {
                    state: "off",
                    residual: [0.; 2],
                },
            );
        };
        let mut camera = self.camera;
        if self.snapping_primary && !camera.perspective {
            camera.ortho_height = (fit.target()[1] as f64 * settings.pixel_world_size) as f32;
        }
        let enabled = self.snapping_primary && settings.snap_camera;
        camera_snap::resolve_pixel(&camera, settings.pixel_world_size, enabled)
    }
    fn camera_snap(&self) -> (Camera, camera_snap::Receipt) {
        if let Some((settings, _)) = self.pixel_state() {
            let (effective, snap) = self.pixel_snap();
            let receipt = camera_snap::Receipt::pixel(
                &self.camera,
                &effective,
                &snap,
                settings.pixel_world_size,
            );
            return (effective, receipt);
        }
        let cache = self.render_cache.borrow();
        let settings = cache.presentation_config.resolution.as_ref();
        let enabled = self.snapping_primary && settings.is_some_and(|r| r.snap_camera);
        let compensate = self.snapping_primary && settings.is_some_and(|r| r.subpixel_compensation);
        let height = post::resolved(
            &cache.presentation_config,
            [self.config.width, self.config.height],
        )
        .internal[1];
        camera_snap::resolve_presentation(&self.camera, height, enabled, compensate)
    }
    fn primary_compensation(&self) -> [f32; 2] {
        if let Some((settings, _)) = self.pixel_state() {
            return if settings.subpixel_compensation {
                self.pixel_snap().1.compose_offset()
            } else {
                [0.; 2]
            };
        }
        let cache = self.render_cache.borrow();
        let enabled = cache
            .presentation_config
            .resolution
            .as_ref()
            .is_some_and(|r| r.snap_camera && r.subpixel_compensation);
        let height = post::resolved(
            &cache.presentation_config,
            [self.config.width, self.config.height],
        )
        .internal[1];
        camera_snap::compensation(&self.camera, height, enabled)
    }
    /// Geometry selection observes the raster camera even when compensated input
    /// rays use the source camera. This keeps LOD thresholds stable at picking.
    fn raster_observer_camera(&self) -> Camera {
        if self.drawing_views {
            return self.render_camera;
        }
        if self.pixel_state().is_some() {
            return self.pixel_snap().0;
        }
        let enabled = self
            .render_cache
            .borrow()
            .presentation_config
            .resolution
            .as_ref()
            .is_some_and(|r| r.snap_camera);
        if !enabled || self.camera.perspective {
            return self.camera;
        }
        self.camera_snap().0
    }
    fn effective_camera(&self) -> Camera {
        // During draws update_camera derives once for each view. Public queries
        // derive live so synchronous policy admission cannot leave stale input.
        if self.drawing_views {
            return self.render_camera;
        }
        // Pixel compose displays the snapped raster shifted by the compensation, and
        // `primary_coordinate` carries that shift, so rays use the raster camera.
        if self.pixel_state().is_some() {
            return self.pixel_snap().0;
        }
        let enabled = self.snapping_primary
            && self
                .render_cache
                .borrow()
                .presentation_config
                .resolution
                .as_ref()
                .is_some_and(|r| r.snap_camera);
        let compensated = self
            .render_cache
            .borrow()
            .presentation_config
            .resolution
            .as_ref()
            .is_some_and(|r| r.subpixel_compensation);
        if !enabled || self.camera.perspective || compensated {
            return self.camera;
        }
        camera_snap::resolve(&self.camera, self.primary_resolution().internal[1], true).0
    }
    fn primary_resolution(&self) -> engine_model::ResolvedResolution {
        if let Some((settings, fit)) = self.pixel_state() {
            return fit.resolved([self.config.width, self.config.height], &settings);
        }
        let cache = self.render_cache.borrow();
        post::resolved(
            &cache.presentation_config,
            [self.config.width, self.config.height],
        )
    }
    // Canvas input includes letterbox bars. Those pixels never address world geometry.
    fn primary_coordinate(&self, nx: f32, ny: f32) -> Option<[f32; 2]> {
        // Pixel mode answers in the primary target's frame (see `effective_camera`).
        if let Some((_, fit)) = self.pixel_state() {
            return fit.target_coordinate(
                [self.config.width, self.config.height],
                [nx, ny],
                self.primary_compensation(),
            );
        }
        post::primary_coordinate(
            [self.config.width, self.config.height],
            self.primary_resolution().viewport,
            [nx, ny],
        )
    }
    fn aspect(&self) -> f32 {
        let size = if self.drawing_views {
            if self.snapping_primary
                && self.camera.perspective
                && self
                    .render_cache
                    .borrow()
                    .presentation_config
                    .pixel
                    .is_none()
            {
                self.primary_resolution().internal
            } else {
                self.active_view_size
            }
        } else if self.pixel_state().is_some() {
            self.primary_resolution().target
        } else {
            self.primary_resolution().internal
        };
        size[0] as f32 / size[1] as f32
    }
    fn world_viewport(&self, size: [u32; 2]) -> [f32; 4] {
        if self.snapping_primary
            && self.camera.perspective
            && self
                .render_cache
                .borrow()
                .presentation_config
                .pixel
                .is_none()
        {
            let resolved = self.primary_resolution();
            let guard = resolved.overscan as f32;
            [
                guard,
                guard,
                resolved.internal[0] as f32,
                resolved.internal[1] as f32,
            ]
        } else {
            [0., 0., size[0] as f32, size[1] as f32]
        }
    }
    fn set_world_viewport(&self, pass: &mut wgpu::RenderPass<'_>, size: [u32; 2]) {
        let [x, y, w, h] = self.world_viewport(size);
        if x != 0. || y != 0. {
            pass.set_viewport(x, y, w, h, 0., 1.);
        }
    }
    fn soft_depth_projection(&self, size: [u32; 2]) -> Mat4 {
        let [x, y, w, h] = self.world_viewport(size);
        if x == 0. && y == 0. {
            self.view_projection
        } else {
            Mat4::from_scale(Vec3::new(w / size[0] as f32, h / size[1] as f32, 1.))
                * self.view_projection
        }
    }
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
            None => None,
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
    fn update_camera(&mut self) {
        let bits = camera_bits(&self.camera);
        if bits != self.last_camera_bits {
            self.last_camera_bits = bits;
            self.camera_revision = self.camera_revision.saturating_add(1);
        }
        self.render_camera = self.camera_snap().0;
        if self.drawing_views && self.snapping_primary && !self.camera.perspective {
            let resolved = self.primary_resolution();
            // Pixel mode sets the overscanned projection height itself.
            if resolved.overscan > 0 && self.pixel_state().is_none() {
                self.render_camera = camera_snap::padded_camera(
                    self.render_camera,
                    resolved.internal,
                    resolved.target,
                );
            }
        }
        self.view_projection = self.render_camera.matrix(self.aspect());
    }
    fn project(&self, point: Vec3) -> Option<Vec2> {
        // Admission may change the primary aspect before another frame updates
        // GPU uniforms. CPU gizmo hit tests must observe the admitted mapping.
        let p = self.effective_camera().matrix(self.aspect()) * point.extend(1.0);
        if p.w <= 0.0 {
            return None;
        }
        let ndc = p.truncate() / p.w;
        Some(Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5))
    }
    fn gizmo_scale(&self, origin: Vec3) -> f32 {
        if self.camera.perspective {
            (self.effective_camera().eye().distance(origin) * 0.13).max(0.05)
        } else {
            self.pixel_snap().0.ortho_height * 0.14
        }
    }
    fn prepare_terrain(
        &mut self,
        entities: &[RenderEntity],
    ) -> Result<BTreeSet<String>, RenderError> {
        let sources = terrain::sources(entities).map_err(error)?;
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
        }
        Ok(sources.into_keys().collect())
    }
    fn terrain_geometry(&self, entity: &RenderEntity) -> Result<Geometry, String> {
        let source = entity.terrain.as_ref().ok_or("Missing terrain source")?;
        let distance = self
            .raster_observer_camera()
            .eye()
            .distance(entity_matrix(entity).transform_point3(Vec3::ZERO));
        let hash = source.source_hash()?;
        let id = self
            .terrain_meshes
            .get_id(&hash)
            .ok_or("Terrain mesh is not prepared")?;
        Ok(Geometry::Terrain(id, source.tier(distance)))
    }
    fn bounds(&self, entity: &RenderEntity) -> Option<(Vec3, Vec3)> {
        let (min, max) = self.undeformed_bounds(entity)?;
        let radius = entity
            .surface
            .as_ref()
            .and_then(|surface| {
                self.programs
                    .borrow()
                    .programs
                    .get(&surface.program)
                    .and_then(|p| p.source.vertex.as_ref().map(|v| v.max_displacement))
            })
            .unwrap_or(0.);
        // The shader deforms in each part's coordinates. Enclose its displacement
        // sphere after the authored source transform, including nonuniform scale.
        let factor = entity
            .mesh_id
            .as_ref()
            .and_then(|id| self.assets.get(id))
            .filter(|_| entity.mesh_node.is_none())
            .map_or(Vec3::ONE, |asset| {
                asset.parts.iter().fold(Vec3::ONE, |factor, part| {
                    let m = part.source_world;
                    factor.max(
                        m.x_axis.truncate().abs()
                            + m.y_axis.truncate().abs()
                            + m.z_axis.truncate().abs(),
                    )
                })
            });
        let extent = factor * radius;
        Some((min - extent, max + extent))
    }
    fn undeformed_bounds(&self, entity: &RenderEntity) -> Option<(Vec3, Vec3)> {
        if entity.instance_set.is_some() {
            return self.instance_set_local_bounds(entity);
        }
        if entity.instance_burst.is_some() {
            return self.burst_local_bounds(entity);
        }
        if let Some(source) = &entity.procedural_mesh {
            source.validate().ok()?;
            let (lo, hi) = source.bounds();
            return Some((Vec3::from_array(lo), Vec3::from_array(hi)));
        }
        if let Some(t) = &entity.terrain {
            let (lo, hi) = t.bounds();
            return Some((Vec3::from_array(lo), Vec3::from_array(hi)));
        }

        if let Some(bounds) = sprites::local_bounds(entity) {
            return Some(bounds);
        }
        if let Some(id) = &entity.mesh_id {
            let asset = self.assets.get(id)?;
            if entity.skin.is_some()
                || entity.morph_weights.is_some()
                || asset
                    .parts
                    .iter()
                    .any(|part| !part.morph_targets.is_empty())
            {
                let inverse = entity_matrix(entity).inverse();
                self.mesh_bounds_transformed(entity, Some(inverse)).ok()?
            } else if let Some(node) = entity.mesh_node {
                skin::bounds(
                    asset
                        .parts
                        .iter()
                        .filter(|p| p.node == Some(node as usize))
                        .flat_map(|p| corners(p.local_bounds.0, p.local_bounds.1)),
                )
            } else {
                Some((asset.min, asset.max))
            }
        } else if let Some(kind) = CurvedKind::parse(&entity.kind) {
            Some(self.curved[kind as usize].local_bounds)
        } else if ["box", "sphere"].contains(&entity.kind.as_str()) {
            Some((Vec3::splat(-0.5), Vec3::splat(0.5)))
        } else {
            None
        }
    }
    fn apply_follow_view(&mut self, view: engine_features::FollowCameraView) {
        self.camera = Camera {
            target: Vec3::from_array(view.target),
            yaw: view.yaw,
            pitch: view.pitch,
            distance: view.distance,
            perspective: view.projection == engine_features::FollowCameraProjection::Perspective,
            flat_2d: false,
            ortho_height: view.ortho_height,
            fov_y: view.fov_y,
            near: view.near,
            far: view.far,
        };
        self.update_camera();
    }
    fn apply_scene_camera(&mut self, entities: &[RenderEntity]) -> bool {
        let Some(entity) = entities.iter().find(|e| e.active && e.camera2d.is_some()) else {
            return false;
        };
        let settings = entity.camera2d.as_ref().unwrap();
        let resolved = self.primary_resolution();
        let logical = self.logical_viewport();
        let viewport = [
            logical[0] * resolved.viewport[2] as f32 / self.config.width as f32,
            logical[1] * resolved.viewport[3] as f32 / self.config.height as f32,
        ];
        self.camera = Camera::authored_2d(
            entity_matrix(entity).transform_point3(Vec3::ZERO)
                + Vec3::new(settings.offset[0], settings.offset[1], 0.),
            settings.height,
            settings.minimum_width,
            settings.viewport_insets,
            viewport,
            self.aspect(),
        );
        self.update_camera();
        true
    }
    fn geometry_visible(&self, entity: &RenderEntity) -> bool {
        entity.lod.as_ref().is_none_or(|lod| {
            lod.visible_at(
                self.raster_observer_camera()
                    .eye()
                    .distance(entity_matrix(entity).transform_point3(Vec3::ZERO)),
            )
        })
    }
    fn part_model(&self, entity: &RenderEntity, part: &Mesh) -> Mat4 {
        if entity.mesh_node.is_some() {
            entity_matrix(entity)
        } else {
            entity_matrix(entity) * part.source_world
        }
    }
    fn mesh_bounds(&self, entity: &RenderEntity) -> Result<Option<(Vec3, Vec3)>, String> {
        self.mesh_bounds_transformed(entity, None)
    }
    fn mesh_bounds_transformed(
        &self,
        entity: &RenderEntity,
        post: Option<Mat4>,
    ) -> Result<Option<(Vec3, Vec3)>, String> {
        let asset = self
            .assets
            .get(entity.mesh_id.as_deref().ok_or("Entity is not a mesh")?)
            .ok_or("Mesh is not loaded")?;
        let palette = skin::palette(entity, &asset.nodes, &asset.skins)?;
        let mut vertices = 0usize;
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for part in asset.parts.iter().filter(|p| {
            entity
                .mesh_node
                .is_none_or(|node| p.node == Some(node as usize))
        }) {
            if vertices + part.cpu_vertices.len() > skin::MAX_DEFORMED_VERTICES {
                return Err("Deformed vertex budget exceeded".into());
            }
            vertices += part.cpu_vertices.len();
            let model = self.part_model(entity, part);
            let transform = match post {
                Some(post) => post * model,
                None => model,
            };
            if let Some((lo, hi)) = skin::positions_bounds(
                &morph::vertices(
                    &part.cpu_vertices,
                    &part.morph_targets,
                    &part.morph_weights,
                    entity.morph_weights.as_deref(),
                )?,
                palette.as_ref(),
                transform,
            )? {
                min = min.min(lo);
                max = max.max(hi);
            }
        }
        Ok(min.is_finite().then_some((min, max)))
    }
    fn scene_bounds(&self, entities: &[RenderEntity]) -> (Vec3, Vec3) {
        self.scene_bounds_iter(entities.iter())
    }
    fn scene_bounds_iter<'a>(
        &self,
        entities: impl Iterator<Item = &'a RenderEntity>,
    ) -> (Vec3, Vec3) {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for e in entities.filter(|e| e.active) {
            if e.skin.is_some() {
                if let Ok(Some((lo, hi))) = self.mesh_bounds(e) {
                    min = min.min(lo);
                    max = max.max(hi);
                }
            } else if let Some((lo, hi)) = self.bounds(e) {
                let matrix = entity_matrix(e);
                for point in corners(lo, hi) {
                    let p = matrix.transform_point3(point);
                    min = min.min(p);
                    max = max.max(p);
                }
            }
        }
        if !min.is_finite() {
            (Vec3::splat(-1.), Vec3::splat(1.))
        } else {
            (min, max)
        }
    }
    fn vertex_buffer(&self, geometry: &Geometry) -> &wgpu::Buffer {
        match geometry {
            Geometry::Morphed(_, _, slot) => &self.morph_pool[*slot as usize].1,
            _ => &self.geometry(geometry).vertices,
        }
    }
    fn geometry(&self, key: &Geometry) -> &Mesh {
        match key {
            Geometry::Procedural(id) => self.procedural_meshes.by_id(*id),
            Geometry::Cube => &self.cube,
            Geometry::Sphere => &self.sphere,
            Geometry::Curved(kind) => &self.curved[*kind as usize],
            Geometry::Terrain(id, tier) => &self.terrain_meshes.by_id(*id)[*tier],
            Geometry::Asset(id, index) | Geometry::Morphed(id, index, _) => {
                &self.assets.by_id(*id).parts[*index]
            }
        }
    }
    fn upload_skin(&mut self, slot: usize, palette: &skin::Palette) {
        let matrices: [[[f32; 4]; 4]; engine_assets::MAX_JOINTS] =
            std::array::from_fn(|i| palette[i].to_cols_array_2d());
        let data: &[u8] = bytemuck::cast_slice(&matrices);
        if let Some(existing) = self.skin_pool.get(slot) {
            self.queue.write_buffer(&existing.buffer, 0, data);
        } else {
            self.skin_pool
                .push(skin_binding(&self.device, &self.skin_layout, palette));
        }
    }
    fn upload_morph(&mut self, slot: usize, vertices: &[Vertex]) -> u32 {
        let data: &[u8] = bytemuck::cast_slice(vertices);
        let needed = data.len();
        if let Some((capacity, buffer)) = self.morph_pool.get(slot)
            && *capacity >= needed
        {
            self.queue.write_buffer(buffer, 0, data);
            return slot as u32;
        }
        let alloc_size = if needed <= 1024 * 1024 {
            needed.next_power_of_two().max(256)
        } else {
            needed
        };
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Reusable actor morph vertices"),
            size: alloc_size as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buffer, 0, data);
        if slot < self.morph_pool.len() {
            self.morph_pool[slot] = (alloc_size, buffer);
        } else {
            self.morph_pool.push((alloc_size, buffer));
        }
        slot as u32
    }
    fn cmp_texture_key(&self, a: TextureKey, b: TextureKey) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if a == b {
            return Ordering::Equal;
        }
        match (a, b) {
            (TextureKey::External(ia), TextureKey::External(ib)) => {
                self.textures.key_of(ia).cmp(self.textures.key_of(ib))
            }
            (TextureKey::Embedded(ma, pa), TextureKey::Embedded(mb, pb)) => self
                .assets
                .key_of(ma)
                .cmp(self.assets.key_of(mb))
                .then_with(|| pa.cmp(&pb)),
            (TextureKey::View(va), TextureKey::View(vb)) => self.view_textures[va.0 as usize]
                .0
                .cmp(&self.view_textures[vb.0 as usize].0),
            _ => a.cmp(&b),
        }
    }
    fn cmp_geometry(&self, a: Geometry, b: Geometry) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if a == b {
            return Ordering::Equal;
        }
        match (a, b) {
            (Geometry::Asset(ma, pa), Geometry::Asset(mb, pb)) => self
                .assets
                .key_of(ma)
                .cmp(self.assets.key_of(mb))
                .then_with(|| pa.cmp(&pb)),
            (Geometry::Morphed(ma, pa, sa), Geometry::Morphed(mb, pb, sb)) => self
                .assets
                .key_of(ma)
                .cmp(self.assets.key_of(mb))
                .then_with(|| pa.cmp(&pb))
                .then_with(|| sa.cmp(&sb)),
            (Geometry::Terrain(ta, la), Geometry::Terrain(tb, lb)) => self
                .terrain_meshes
                .key_of(ta)
                .cmp(self.terrain_meshes.key_of(tb))
                .then_with(|| la.cmp(&lb)),
            (Geometry::Procedural(pa), Geometry::Procedural(pb)) => self
                .procedural_meshes
                .key_of(pa)
                .cmp(self.procedural_meshes.key_of(pb)),
            _ => a.cmp(&b),
        }
    }
    fn cmp_material_key(
        &self,
        programs: &program_gpu::Cache,
        a: &MaterialKey,
        b: &MaterialKey,
    ) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        for (ta, tb) in a.textures.iter().zip(&b.textures) {
            let ord = self.cmp_texture_key(*ta, *tb);
            if ord != Ordering::Equal {
                return ord;
            }
        }
        let ord = a.parameters.cmp(&b.parameters);
        if ord != Ordering::Equal {
            return ord;
        }
        if a.program != b.program {
            let ord = match (a.program, b.program) {
                (Some(pa), Some(pb)) => programs
                    .programs
                    .key_of(pa)
                    .cmp(programs.programs.key_of(pb)),
                _ => a.program.cmp(&b.program),
            };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        let ord = a.program_parameters.cmp(&b.program_parameters);
        if ord != Ordering::Equal {
            return ord;
        }
        for (ta, tb) in a.program_textures.iter().zip(&b.program_textures) {
            let ord = self.cmp_texture_key(*ta, *tb);
            if ord != Ordering::Equal {
                return ord;
            }
        }
        let ord = a.program_data.cmp(&b.program_data);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = self.cmp_texture_key(a.environment_texture, b.environment_texture);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = self.cmp_texture_key(a.lightmap_texture, b.lightmap_texture);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = a.environment_parameters.cmp(&b.environment_parameters);
        if ord != Ordering::Equal {
            return ord;
        }
        let ord = a.toon_parameters.cmp(&b.toon_parameters);
        if ord != Ordering::Equal {
            return ord;
        }
        self.cmp_texture_key(a.toon_palette, b.toon_palette)
    }
    fn draw_trail_batch(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        chunk: &trails::Batch<'_>,
        material: &MaterialKey,
        material_slot: usize,
        soft: &wgpu::BindGroup,
        weighted: Option<oit::Phase>,
    ) {
        let pipelines = self.scene_pipelines();
        let pipeline = match (chunk.dimension, chunk.additive) {
            (engine_features::TrailDimension::Xy, false) => &pipelines.trails_xy,
            (engine_features::TrailDimension::Xy, true) => &pipelines.additive_trails_xy,
            (engine_features::TrailDimension::Billboard, false) => &pipelines.trails,
            (engine_features::TrailDimension::Billboard, true) => &pipelines.additive_trails,
        };
        let texture = chunk.texture.map_or(&self.white_sprite, |id| {
            &self.textures.get(id).unwrap().sprite_linear
        });
        pass.set_pipeline(if let Some(phase) = weighted {
            self.oit.as_ref().unwrap().trails.get(phase)
        } else {
            pipeline
        });
        if let Some(id) = material.program {
            let programs = self.programs.borrow();
            let program = programs.programs.by_id(id).surface();
            let color = if self.active_hdr {
                program.hdr.as_ref().unwrap_or(&program.ldr)
            } else {
                &program.ldr
            };
            let effects = &color.effects;
            pass.set_pipeline(if let Some(phase) = weighted {
                program.effects_oit.as_ref().unwrap().trails.get(phase)
            } else {
                match (chunk.dimension, chunk.additive) {
                    (engine_features::TrailDimension::Xy, false) => &effects.trails_xy,
                    (engine_features::TrailDimension::Xy, true) => &effects.additive_trails_xy,
                    (engine_features::TrailDimension::Billboard, false) => &effects.trails,
                    (engine_features::TrailDimension::Billboard, true) => &effects.additive_trails,
                }
            });
        }
        pass.set_bind_group(0, &self.camera_group, &[]);
        pass.set_bind_group(1, texture, &[]);
        pass.set_bind_group(2, &self.materials.binding(material_slot).group, &[]);
        pass.set_bind_group(3, soft, &[]);
        pass.set_vertex_buffer(0, self.trail_buffer.slice(..));
        pass.draw(chunk.start..chunk.end, 0..1);
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_transparent(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        draw: &TransparentDraw<'_>,
        batches: &[Batch],
        material: &MaterialKey,
        material_slot: usize,
        soft: &wgpu::BindGroup,
        weighted: Option<oit::Phase>,
    ) {
        match draw {
            TransparentDraw::Trail(batch) => {
                self.draw_trail_batch(pass, batch, material, material_slot, soft, weighted)
            }
            TransparentDraw::Mesh(index) => {
                self.draw_mesh_batch(pass, &batches[*index], false, weighted)
            }
            TransparentDraw::Particles(batch) => {
                pass.set_pipeline(if let Some(phase) = weighted {
                    self.oit.as_ref().unwrap().particles.get(phase)
                } else if batch.additive {
                    &self.scene_pipelines().additive_particles
                } else {
                    &self.scene_pipelines().particles
                });
                if let Some(id) = material.program {
                    let programs = self.programs.borrow();
                    let program = programs.programs.by_id(id).surface();
                    let color = if self.active_hdr {
                        program.hdr.as_ref().unwrap_or(&program.ldr)
                    } else {
                        &program.ldr
                    };
                    pass.set_pipeline(if let Some(phase) = weighted {
                        program.effects_oit.as_ref().unwrap().particles.get(phase)
                    } else if batch.additive {
                        &color.effects.additive_particles
                    } else {
                        &color.effects.particles
                    });
                }
                pass.set_bind_group(0, &self.camera_group, &[]);
                pass.set_bind_group(1, self.quad_texture(batch), &[]);
                pass.set_bind_group(2, &self.materials.binding(material_slot).group, &[]);
                pass.set_bind_group(3, soft, &[]);
                pass.set_vertex_buffer(0, self.particle_buffer.slice(..));
                pass.draw(0..6, batch.start..batch.end);
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_view(
        &mut self,
        entities: &[RenderEntity],
        particle_instances: &[engine_features::ParticleRenderInstance],
        trail_strips: &[engine_features::TrailRenderStrip],
        target: &post::Target,
        settings: &engine_model::PostProcessSettings,
        exclude_view_textures: bool,
        pre_debug: Option<&debug::Frame>,
        presence: EntityPresence,
    ) -> Result<(), RenderError> {
        // Every Result exit returns cleared, bounded storage to the renderer.
        // GPU writes copy these owned values; no borrowed scene data survives.
        let mut buffers = ViewScratch {
            uploads: self.cpu_staging.take(),
            particles: std::mem::take(&mut self.particle_scratch),
            containers: std::mem::take(&mut self.view_containers),
        };
        let result = self.draw_view_staged(
            entities,
            particle_instances,
            trail_strips,
            target,
            settings,
            exclude_view_textures,
            pre_debug,
            presence,
            &mut buffers,
        );
        buffers.containers.recycle();
        self.cpu_staging.finish(buffers.uploads, result.is_ok());
        self.particle_scratch = buffers.particles;
        self.view_containers = buffers.containers;
        result
    }
    #[allow(clippy::too_many_arguments)]
    fn draw_view_staged<'a>(
        &mut self,
        entities: &'a [RenderEntity],
        particle_instances: &'a [engine_features::ParticleRenderInstance],
        trail_strips: &'a [engine_features::TrailRenderStrip],
        target: &post::Target,
        settings: &engine_model::PostProcessSettings,
        exclude_view_textures: bool,
        pre_debug: Option<&debug::Frame>,
        presence: EntityPresence,
        staging: &mut ViewScratch,
    ) -> Result<(), RenderError> {
        #[cfg(feature = "allocation-tracing")]
        let mut work = crate::allocation_probe::Scope::new();
        // Use the exact padded/snapped projection used by this view's shaders.
        // Recompute for every secondary and primary view; this is not simulation state.
        let mut gpu_visible: BorrowedVecLease<'_, &'static str, &'a str> =
            BorrowedVecLease::new(&mut staging.containers.gpu_visible);
        if presence.gpu_particles {
            gpu_visible.extend(
                entities
                    .iter()
                    .filter(|e| e.active && !(exclude_view_textures && e.view_texture.is_some()))
                    .filter_map(|e| {
                        let source = e.gpu_particle_emitter.as_ref()?;
                        let state = e.gpu_particle_state.as_ref()?;
                        gpu_bounds::visible(source, state, entity_matrix(e), self.view_projection)
                            .then_some(e.id.as_str())
                    }),
            );
            gpu_visible.sort_unstable();
            gpu_visible.dedup();
        }
        let has_effects = !particle_instances.is_empty() || !trail_strips.is_empty();
        let mut hidden_emitters: BorrowedVecLease<'_, &'static str, &'a str> =
            BorrowedVecLease::new(&mut staging.containers.hidden_emitters);
        if has_effects {
            hidden_emitters.extend(
                entities
                    .iter()
                    .filter(|e| !e.active && !(exclude_view_textures && e.view_texture.is_some()))
                    .map(|e| e.id.as_str()),
            );
            hidden_emitters.sort_unstable();
            hidden_emitters.dedup();
        }
        let mesh_particles = if particle_instances.iter().any(|p| p.mesh.is_some()) {
            particles::meshes_sorted(particle_instances, &hidden_emitters).map_err(error)?
        } else {
            Vec::new()
        };
        // Bound source complexity before expanding repeated imported geometry.
        let mut particle_triangles = 0usize;
        for p in &mesh_particles {
            let asset = self
                .assets
                .get(p.mesh_id.as_ref().unwrap())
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
            particle_triangles += asset
                .parts
                .iter()
                .map(|part| part.count as usize / 3)
                .sum::<usize>();
        }
        if particle_triangles > 131072 {
            return Err(error("Mesh particle frame exceeds 131072 triangles"));
        }

        if let Some(message) = self.gpu_failure() {
            return Err(error(message));
        }
        // Validate the complete lighting candidate before writing any frame buffers.
        let lighting2d_active = if presence.light2d {
            lighting2d::extract_if_active_into(entities, &mut staging.containers.lighting2d_scratch)
                .map_err(error)?
        } else {
            false
        };
        let sprite_batches = Arc::clone(&self.sprite_batches);
        let mut sprite_quads: BorrowedVecLease<'_, sprites::Quad<'static>, sprites::Quad<'_>> =
            BorrowedVecLease::new(&mut staging.containers.sprite_quads);
        let sprite_statistics = if presence.sprite_or_tilemap || !sprite_batches.batches.is_empty()
        {
            #[cfg(feature = "allocation-tracing")]
            let _preparation = crate::allocation_probe::PreparationScope::new(0);
            let view_projection = self.effective_camera().matrix(self.aspect());
            let mut statistics = if presence.sprite_or_tilemap {
                sprites::extract_visible_quads_into(entities, view_projection, &mut sprite_quads)
                    .map_err(error)?
            } else {
                sprites::VisibilityStatistics::default()
            };
            if !sprite_batches.batches.is_empty() {
                sprites::append_validated_batch_quads(
                    &sprite_batches,
                    Some(view_projection),
                    &mut sprite_quads,
                    &mut statistics,
                )
                .map_err(error)?;
            }
            statistics
        } else {
            sprites::VisibilityStatistics::default()
        };
        for batch in &sprite_batches.batches {
            if batch.instances.iter().any(|inst| inst.tint[3] > 0.)
                && !self.textures.contains_key(&batch.texture)
            {
                return Err(error(format!(
                    "Quad texture {} is not loaded",
                    batch.texture
                )));
            }
        }
        self.sprite_visibility = sprite_statistics;
        let sprite_materials = &mut staging.containers.sprite_materials;
        let sprite_material_used = &mut staging.containers.sprite_material_used;
        let sprite_material_cache = &mut staging.containers.sprite_material_cache;
        // Camera visibility must not hide missing assets or invalid authored
        // surface parameters. Host asset discovery/retention also stays complete.
        if presence.sprite_or_tilemap {
            for entity in entities.iter().filter(|entity| entity.active) {
                let texture = if let Some(sprite) = &entity.sprite {
                    (sprite.tint[3] > 0. || entity.surface.is_some()).then_some(&sprite.texture)
                } else if let Some(map) = &entity.tilemap {
                    (map.tint[3] > 0. || entity.surface.is_some()).then_some(&map.texture)
                } else {
                    None
                };
                if let Some(texture) = texture {
                    let missing = !self.textures.contains_key(texture);
                    if (missing || entity.surface.is_some())
                        && (entity.sprite.is_some()
                            || entity
                                .tilemap
                                .as_ref()
                                .is_some_and(|map| map.tiles.iter().any(Option::is_some)))
                    {
                        if missing {
                            return Err(missing_asset_error(
                                "Quad texture",
                                texture,
                                "is not loaded",
                            ));
                        }
                        let surface = entity.surface.as_deref();
                        let normal = entity
                            .light2d_receiver
                            .as_ref()
                            .and_then(|r| r.normal_texture.as_deref());
                        let normal_id = match normal {
                            Some(id) => Some(
                                self.textures
                                    .get_id(id)
                                    .ok_or_else(|| texture_not_loaded_error(id))?,
                            ),
                            None => None,
                        };
                        let cache_key = (
                            surface.map(|s| s as *const engine_model::SurfaceDefinition as usize),
                            normal_id,
                        );
                        if let std::collections::hash_map::Entry::Vacant(slot) =
                            sprite_material_cache.entry(cache_key)
                        {
                            let key = self.sprite_material(surface, normal)?;
                            let idx = sprite_materials.len();
                            sprite_materials.push(key);
                            sprite_material_used.push(false);
                            slot.insert(idx);
                        }
                    }
                }
            }
        }
        let mut effect_surfaces: BorrowedVecLease<
            '_,
            (&'static str, &'static engine_model::SurfaceDefinition),
            (&'a str, &'a engine_model::SurfaceDefinition),
        > = BorrowedVecLease::new(&mut staging.containers.effect_surfaces);
        if has_effects && presence.surface {
            effect_surfaces.extend(
                entities
                    .iter()
                    .filter(|e| !(exclude_view_textures && e.view_texture.is_some()))
                    .filter_map(|e| e.surface.as_deref().map(|surface| (e.id.as_str(), surface))),
            );
            effect_surfaces.sort_unstable_by_key(|(id, _)| *id);
        }
        let mut particle_frame = staging.particles.lease();
        if !particle_instances.is_empty() {
            particles::fill_frame(
                particle_instances,
                &self.effective_camera(),
                self.aspect(),
                &hidden_emitters,
                &effect_surfaces,
                &mut particle_frame,
            )
            .map_err(error)?;
        }
        self.decal_receiver_visits = 0;
        let mut decal_input = 0usize;
        let mut decal_output = 0usize;
        if presence.decal {
            let receivers = decal_receivers::Receivers::collect(entities).map_err(error)?;
            self.decal_receiver_visits = receivers.visited;
            // Scratch is view-local: rejected draws cannot retain stale geometry.
            // Lazily initialize clipping buffers only when a visible decal needs them.
            let mut clip_scratch = None;
            let source = &mut staging.containers.decal_source;
            for owner in &receivers.owners {
                let decal = owner.decal.as_ref().unwrap();
                decal.validate().map_err(error)?;
                if !self.textures.contains_key(&decal.texture) {
                    return Err(error("Decal texture is not loaded"));
                }
                let receiver = receivers
                    .get(&decal.receiver)
                    .ok_or_else(|| error("Decal receiver is missing"))?;
                if receiver.skin.is_some()
                    || receiver.morph_weights.is_some()
                    || receiver.decal.is_some()
                {
                    return Err(error("Decals require a nondeformed receiver"));
                }
                if !owner.active || !receiver.active || !self.geometry_visible(receiver) {
                    continue;
                }
                source.clear();
                let mut append = |mesh: &Mesh, model: Mat4| -> Result<(), RenderError> {
                    decal_input += mesh.triangles.len() / 3;
                    if decal_input > decals::MAX_INPUT {
                        return Err(error("Decal view exceeds 131072 receiver triangles"));
                    }
                    for tri in mesh.triangles.as_chunks::<3>().0 {
                        source.push(std::array::from_fn(|i| {
                            model.transform_point3(Vec3::from_array(
                                mesh.cpu_vertices[tri[i] as usize].position,
                            ))
                        }));
                    }
                    Ok(())
                };
                if let Some(id) = &receiver.mesh_id {
                    let asset = self
                        .assets
                        .get(id)
                        .ok_or_else(|| error("Decal receiver mesh is not loaded"))?;
                    for part in asset.parts.iter().filter(|p| {
                        receiver
                            .mesh_node
                            .is_none_or(|n| p.node == Some(n as usize))
                    }) {
                        if !part.morph_targets.is_empty() {
                            return Err(error("Decals do not support morphed receiver assets"));
                        }
                        append(part, self.part_model(receiver, part))?;
                    }
                } else {
                    let geometry = if receiver.terrain.is_some() {
                        self.terrain_geometry(receiver)?
                    } else {
                        match receiver.kind.as_str() {
                            "box" => Geometry::Cube,
                            "sphere" => Geometry::Sphere,
                            _ => match CurvedKind::parse(&receiver.kind) {
                                Some(kind) => Geometry::Curved(kind),
                                None => {
                                    return Err(error("Decal receiver has no supported geometry"));
                                }
                            },
                        }
                    };
                    append(self.geometry(&geometry), entity_matrix(receiver))?;
                }
                let emitted = decals::project_into(
                    owner,
                    source,
                    &self.effective_camera(),
                    clip_scratch.get_or_insert_with(decals::Scratch::default),
                    &mut particle_frame.billboards,
                )
                .map_err(error)?;
                decal_output += emitted;
                if decal_output > decals::MAX_OUTPUT {
                    return Err(error("Decal view exceeds 8192 output triangles"));
                }
            }
        }
        self.effects_receipts = [decal_input, decal_output, particle_triangles];
        let trail_scratch = &mut staging.containers.trail_scratch;
        let mut trail_chunks: BorrowedVecLease<'_, trails::Chunk<'static>, trails::Chunk<'_>> =
            BorrowedVecLease::new(&mut staging.containers.trail_chunks);
        let (trail_statistics, trail_needs_soft_depth) = if trail_strips.is_empty() {
            trail_scratch.vertices.clear();
            (trails::Statistics::default(), false)
        } else {
            trails::fill_frame_sorted(
                trail_strips,
                &self.effective_camera(),
                self.aspect(),
                &hidden_emitters,
                &effect_surfaces,
                trail_scratch,
                &mut trail_chunks,
            )
            .map_err(error)?
        };
        for chunk in trail_chunks.iter() {
            if let Some(texture) = chunk.texture
                && !self.textures.contains_key(texture)
            {
                return Err(missing_asset_error(
                    "Trail texture",
                    texture,
                    "is not loaded",
                ));
            }
        }
        self.trail_vertex_count = trail_scratch.vertices.len();
        self.trail_statistics = trail_statistics;
        if trail_scratch.vertices.len() > self.trail_capacity {
            self.trail_capacity = trail_scratch.vertices.len().next_power_of_two();
            self.trail_buffer = trails_gpu::vertex_buffer(&self.device, self.trail_capacity);
        }
        if !trail_scratch.vertices.is_empty() {
            self.queue.write_buffer(
                &self.trail_buffer,
                0,
                bytemuck::cast_slice(&trail_scratch.vertices),
            );
        }
        self.particle_count = particle_instances.len();
        self.particle_culled = particle_frame.culled;
        self.particle_hidden = particle_frame.hidden;
        sprite_quads.extend(std::mem::take(&mut particle_frame.xy));
        sprites::sort_quads_with_scratch(
            &mut sprite_quads,
            &mut staging.containers.sprite_sort_order,
        );
        // Cutout pixel sprites leave the transparent painter list for the opaque pass.
        // The stable sort keeps painter order inside each group, and the cutout group
        // follows the blend group so one instance buffer serves both.
        let is_cutout = |quad: &sprites::Quad<'_>| quad.instance.pixel[2] > 0.5;
        if sprite_quads.iter().any(is_cutout) {
            sprite_quads.sort_by_key(is_cutout);
        }
        let blend_count = sprite_quads.partition_point(|quad| !is_cutout(quad));
        for quad in &mut sprite_quads[blend_count..] {
            quad.instance.pixel[3] = self.outline_frame.owner(quad.entity).unwrap_or(0) as f32;
        }
        let mut xy_draws: BorrowedVecLease<'_, trails::XyDraw<'static>, trails::XyDraw<'_>> =
            BorrowedVecLease::new(&mut staging.containers.xy_draws);
        fill_xy_draws(&sprite_quads[..blend_count], &trail_chunks, &mut xy_draws);
        let mut cutout_batches: BorrowedVecLease<
            '_,
            sprites::QuadBatch<'static>,
            sprites::QuadBatch<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.cutout_batches);
        fill_quad_batches(
            &sprite_quads[blend_count..],
            blend_count as u32,
            &mut cutout_batches,
        );
        // Validate textures once per draw batch (and per billboard particle) instead of
        // repeating up to 65,536 hashmap lookups per quad.
        for draw in xy_draws.iter() {
            if let trails::XyDraw::Quads(batch) = draw
                && let Some(texture) = batch.texture
                && !self.textures.contains_key(texture)
            {
                return Err(missing_asset_error(
                    "Quad texture",
                    texture,
                    "is not loaded",
                ));
            }
        }
        for batch in cutout_batches.iter() {
            if let Some(texture) = batch.texture
                && !self.textures.contains_key(texture)
            {
                return Err(missing_asset_error(
                    "Quad texture",
                    texture,
                    "is not loaded",
                ));
            }
        }
        for billboard in &particle_frame.billboards {
            if let Some(texture) = billboard.quad.texture
                && !self.textures.contains_key(texture)
            {
                return Err(missing_asset_error(
                    "Quad texture",
                    texture,
                    "is not loaded",
                ));
            }
        }
        self.sprite_count = sprite_quads.len() as u32;
        self.sprite_batch_count = xy_draws
            .iter()
            .filter(|draw| matches!(draw, trails::XyDraw::Quads(_)))
            .count() as u32;
        if sprite_quads.len() > self.sprite_capacity {
            self.sprite_capacity = sprite_quads
                .len()
                .next_power_of_two()
                .max(self.sprite_capacity.saturating_mul(2));
            self.sprite_buffer = sprites_gpu::instance_buffer(&self.device, self.sprite_capacity);
        }
        if !sprite_quads.is_empty() {
            // Keep CPU staging within PER_BUFFER_LIMIT so 16k-65k sprite frames upload in
            // bounded chunks without triggering a 10+ MiB trim/reallocation every frame.
            let max_chunk =
                (staging::PER_BUFFER_LIMIT / std::mem::size_of::<sprites::Instance>()).max(1);
            if sprite_quads.len() <= max_chunk {
                staging
                    .uploads
                    .sprites
                    .extend(sprite_quads.iter().map(|q| q.instance));
                self.queue.write_buffer(
                    &self.sprite_buffer,
                    0,
                    bytemuck::cast_slice(&staging.uploads.sprites),
                );
            } else {
                let stride = std::mem::size_of::<sprites::Instance>() as u64;
                for (chunk_idx, chunk) in sprite_quads.chunks(max_chunk).enumerate() {
                    staging.uploads.sprites.clear();
                    staging
                        .uploads
                        .sprites
                        .extend(chunk.iter().map(|q| q.instance));
                    let byte_offset = (chunk_idx * max_chunk) as u64 * stride;
                    self.queue.write_buffer(
                        &self.sprite_buffer,
                        byte_offset,
                        bytemuck::cast_slice(&staging.uploads.sprites),
                    );
                }
            }
        }
        let group_map = &mut staging.containers.group_map;
        let group_keys = &mut staging.containers.group_keys;
        let group_lists = &mut staging.containers.group_lists;
        let mut last_group: Option<(GroupKey, usize)> = None;
        let mut admitted_instances = 0;
        let cam = self.effective_camera();
        let cam_eye = cam.eye();
        let view_direction = (cam.target - cam_eye).normalize();
        let mut skin_count = 0usize;
        self.skin_draws = 0;
        self.toon_row_clamped.set(0);
        self.skin_vertices = 0;
        self.morph_vertices = 0;
        let mut morph_uploads = 0usize;
        self.lod_culled = 0;
        self.dither_skipped = 0;
        self.mesh_lod_receipts.clear();
        self.terrain_receipts.clear();
        self.environment_receipts.begin_view();
        let environment = if presence.environment {
            environment::frame(entities).map_err(error)?
        } else {
            environment::Frame::default()
        };
        #[cfg(feature = "allocation-tracing")]
        work.stage(1);
        // Ordinary entities are already complete projections. Only mesh LOD
        // needs owned per-view substitutions; keep those alive through encoding
        // so borrowed material/entity identities cannot outlive their source.
        let selected_meshes = if presence.mesh_lod {
            selection::Selection::new(entities, |e| {
                (e.active
                    && !(exclude_view_textures && e.view_texture.is_some())
                    && e.mesh_lod.is_some())
                .then(|| self.mesh_level_selection(e))
            })
        } else {
            selection::Selection::borrowed(entities)
        };
        let mut transparent: BorrowedVecLease<
            '_,
            TransparentPending<'static>,
            TransparentPending<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.transparent);
        #[cfg(feature = "allocation-tracing")]
        work.stage(2);
        for (e, fade) in selected_meshes
            .iter()
            .filter(|(e, _)| e.active && !(exclude_view_textures && e.view_texture.is_some()))
            .chain(mesh_particles.iter().map(|e| (e, 0.)))
        {
            // engine.dither_fade@1 drives the same lane as mesh LOD (the two are
            // never combined on one entity).
            let fade = match stability::lane(e) {
                stability::Lane::Unset => fade,
                stability::Lane::Value(lane) => lane,
                stability::Lane::Skip => {
                    self.dither_skipped += 1;
                    continue;
                }
            };
            if e.mesh_lod.is_some() {
                self.mesh_lod_receipts.push(MeshLodReceipt {
                    entity: e.id.clone(),
                    asset: e.mesh_id.clone(),
                    fade,
                });
            }
            if !self.geometry_visible(e) {
                self.lod_culled += 1;
                continue;
            }
            let world = entity_matrix(e);
            let world_origin = world.transform_point3(Vec3::ZERO);
            let selected_environment = environment.select(world_origin);
            if e.mesh_id.is_some()
                || e.procedural_mesh.is_some()
                || e.terrain.is_some()
                || ["box", "sphere", "capsule", "cylinder", "ring"].contains(&e.kind.as_str())
            {
                #[cfg(feature = "allocation-tracing")]
                let _diagnostics = crate::allocation_probe::EnvironmentScope::new();
                self.environment_receipts.push(
                    &e.id,
                    selected_environment.map(|v| v.entity),
                    e.lightmap.as_ref().map(|v| v.texture.as_str()),
                );
            }
            if let Some(id) = &e.mesh_id {
                let (mesh_id, palette, part_count) = {
                    let (mesh_id, asset) = self.assets.get_with_id(id).ok_or_else(|| {
                        missing_asset_error(
                            "Mesh asset",
                            id,
                            "is not loaded. Import its GLB bytes before drawing.",
                        )
                    })?;
                    let palette = skin::palette(e, &asset.nodes, &asset.skins).map_err(error)?;
                    (mesh_id, palette, asset.parts.len())
                };
                let palette_index = if let Some(palette) = &palette {
                    if skin_count >= skin::MAX_SKIN_BINDINGS {
                        return Err(error("Skinned draw budget exceeds 512 mesh entities"));
                    }
                    let index = skin_count;
                    self.upload_skin(index, palette);
                    skin_count += 1;
                    Some(index)
                } else {
                    None
                };
                for index in 0..part_count {
                    let node_matches = {
                        let part = &self.assets.by_id(mesh_id).parts[index];
                        e.mesh_node
                            .is_none_or(|node| part.node == Some(node as usize))
                    };
                    if !node_matches {
                        continue;
                    }
                    admitted_instances =
                        material::admit_instances(admitted_instances, 1).map_err(error)?;
                    let (morphed_verts, draw_center, features, material, instance) = {
                        let part = &self.assets.by_id(mesh_id).parts[index];
                        let sampled_vertices = morph::vertices(
                            &part.cpu_vertices,
                            &part.morph_targets,
                            &part.morph_weights,
                            e.morph_weights.as_deref(),
                        )
                        .map_err(error)?;
                        let morphed = matches!(sampled_vertices, std::borrow::Cow::Owned(_));
                        if morphed {
                            self.morph_vertices += sampled_vertices.len();
                            if self.morph_vertices > skin::MAX_DEFORMED_VERTICES {
                                return Err(error(
                                    "Morphed vertex budget exceeds 2,000,000 per frame",
                                ));
                            }
                        }
                        let model = self.part_model(e, part);
                        let blended = if e.material_override {
                            e.material_features
                                .as_deref()
                                .map(material::Values::authored)
                                .unwrap_or_default()
                                .blended()
                        } else {
                            part.features.blended()
                        };
                        let mut draw_center = Vec3::ZERO;
                        if palette.is_some() || morphed {
                            self.skin_vertices += part.cpu_vertices.len();
                            if self.skin_vertices > skin::MAX_DEFORMED_VERTICES {
                                return Err(error(
                                    "Skinned CPU bounds/picking exceeds 2,000,000 vertices per frame",
                                ));
                            }
                            if blended {
                                draw_center = skin::positions_bounds(
                                    &sampled_vertices,
                                    palette.as_ref(),
                                    model,
                                )
                                .map_err(error)?
                                .map_or_else(
                                    || {
                                        model.transform_point3(
                                            (part.local_bounds.0 + part.local_bounds.1) * 0.5,
                                        )
                                    },
                                    |(min, max)| (min + max) * 0.5,
                                );
                            } else if let Some(palette) = palette.as_ref() {
                                skin::validate_skin(&sampled_vertices, palette, model)
                                    .map_err(error)?;
                            } else if !model.is_finite()
                                || sampled_vertices
                                    .iter()
                                    .any(|v| !model.transform_point3(v.position.into()).is_finite())
                            {
                                return Err(error("Deformed mesh position is nonfinite"));
                            }
                            self.skin_draws += 1;
                        } else if blended {
                            draw_center = model.transform_point3(
                                (part.local_bounds.0 + part.local_bounds.1) * 0.5,
                            );
                        }
                        let (color, roughness, metallic) = if e.material_override {
                            (e.color, e.roughness, e.metallic)
                        } else {
                            (part.color, part.roughness, part.metallic)
                        };
                        let (features, material) = if e.material_override {
                            self.count_toon_row_clamp(e, part.material_name.as_deref());
                            self.authored_part_material(e, part.material_name.as_deref())?
                        } else {
                            let textures = [
                                part.color_texture,
                                part.normal_texture,
                                part.metallic_roughness_texture,
                                part.emissive_texture,
                                part.occlusion_texture,
                            ]
                            .map(|texture| {
                                texture
                                    .map(|i| TextureKey::Embedded(mesh_id, i))
                                    .unwrap_or(TextureKey::White)
                            });
                            let parameters =
                                part.features.parameters(textures[1] != TextureKey::White);
                            (
                                part.features,
                                self.attach_surface(
                                    MaterialKey::new(textures, parameters),
                                    e.surface.as_deref(),
                                )?,
                            )
                        };
                        let material =
                            self.attach_environment(material, e, selected_environment)?;
                        if let Some(map) = &e.lightmap
                            && !(if map.transform.tex_coord == 0 {
                                part.has_uv
                            } else {
                                part.has_uv1
                            })
                        {
                            return Err(error(
                                "Mesh primitive is missing selected lightmap UV set",
                            ));
                        }
                        for (map, transform) in material.textures.iter().zip(features.transforms) {
                            if *map != TextureKey::White
                                && !(if transform.tex_coord == 0 {
                                    part.has_uv
                                } else {
                                    part.has_uv1
                                })
                            {
                                return Err(missing_uv_error(id, index, transform.tex_coord));
                            }
                        }
                        let mut instance = Instance::with_model(model, color, roughness, metallic);
                        instance.normal[0][3] = fade;
                        instance.color[3] = features.opacity;
                        instance.material[2] = if palette.is_some() { 1. } else { 0. };
                        instance.material[3] += if features.double_sided { 1. } else { 0. };
                        let morphed_verts = match sampled_vertices {
                            std::borrow::Cow::Owned(verts) => Some(verts),
                            std::borrow::Cow::Borrowed(_) => None,
                        };
                        (morphed_verts, draw_center, features, material, instance)
                    };
                    let geometry = if let Some(verts) = morphed_verts {
                        let slot = self.upload_morph(morph_uploads, &verts);
                        morph_uploads += 1;
                        Geometry::Morphed(mesh_id, index, slot)
                    } else {
                        Geometry::Asset(mesh_id, index)
                    };
                    if features.blended() {
                        transparent.push((
                            (draw_center - cam_eye).dot(view_direction),
                            (
                                geometry,
                                material,
                                palette_index,
                                instance,
                                e.id.as_str(),
                                index,
                            ),
                        ));
                    } else {
                        let group_key = (geometry, material, palette_index);
                        let slot = if let Some((prev, slot)) = last_group
                            && prev == group_key
                        {
                            slot
                        } else {
                            let slot = if let Some(&slot) = group_map.get(&group_key) {
                                slot
                            } else {
                                let slot = group_keys.len();
                                group_keys.push(group_key);
                                if slot >= group_lists.len() {
                                    group_lists.push(Vec::new());
                                }
                                group_map.insert(group_key, slot);
                                slot
                            };
                            last_group = Some((group_key, slot));
                            slot
                        };
                        group_lists[slot].push(instance);
                    }
                }
            } else {
                let mut terrain_blend = None;
                let key = if let Some(source) = &e.procedural_mesh {
                    let hash = source.content_hash().map_err(error)?;
                    let id = self
                        .procedural_meshes
                        .get_id(&hash)
                        .ok_or_else(|| error("Procedural mesh is not prepared"))?;
                    Geometry::Procedural(id)
                } else if let Some(terrain) = &e.terrain {
                    let key = self.terrain_geometry(e).map_err(error)?;
                    let Geometry::Terrain(source, tier) = key else {
                        unreachable!()
                    };
                    let blend = terrain.lod_sample(cam_eye.distance(world_origin)).1;
                    terrain_blend = Some(blend);
                    self.terrain_receipts.push(TerrainReceipt {
                        entity: e.id.clone(),
                        source: self.terrain_meshes.key_of(source).to_owned(),
                        tier,
                        blend,
                        triangles: self.geometry(&key).count / 3,
                    });
                    key
                } else {
                    match e.kind.as_str() {
                        "box" => Geometry::Cube,
                        "sphere" => Geometry::Sphere,
                        _ => match CurvedKind::parse(&e.kind) {
                            Some(kind) => Geometry::Curved(kind),
                            None => continue,
                        },
                    }
                };
                admitted_instances =
                    material::admit_instances(admitted_instances, 1).map_err(error)?;
                let (features, material) = self.authored_material(e)?;
                self.count_toon_row_clamp(e, None);
                let material = self.attach_environment(material, e, selected_environment)?;
                if material
                    .textures
                    .iter()
                    .zip(features.transforms)
                    .any(|(map, transform)| *map != TextureKey::White && transform.tex_coord == 1)
                {
                    return Err(error(
                        "Generated primitive geometry has UV0 only; authored maps cannot select UV1",
                    ));
                }
                let mut instance = Instance::with_model(world, e.color, e.roughness, e.metallic);
                instance.normal[0][3] = fade;
                if let Some(blend) = terrain_blend {
                    instance.material[2] = -1. - blend;
                }
                instance.color[3] = features.opacity;
                instance.material[3] += if features.double_sided { 1. } else { 0. };
                if features.blended() {
                    transparent.push((
                        (world_origin - cam_eye).dot(view_direction),
                        (key, material, None, instance, e.id.as_str(), 0),
                    ));
                } else {
                    let group_key = (key, material, None);
                    let slot = if let Some((prev, slot)) = last_group
                        && prev == group_key
                    {
                        slot
                    } else {
                        let slot = if let Some(&slot) = group_map.get(&group_key) {
                            slot
                        } else {
                            let slot = group_keys.len();
                            group_keys.push(group_key);
                            if slot >= group_lists.len() {
                                group_lists.push(Vec::new());
                            }
                            group_map.insert(group_key, slot);
                            slot
                        };
                        last_group = Some((group_key, slot));
                        slot
                    };
                    group_lists[slot].push(instance);
                }
            }
        }
        #[cfg(feature = "allocation-tracing")]
        work.stage(3);
        self.morph_uploads = morph_uploads;
        if self.morph_pool.len() > morph_uploads {
            let excess_bytes: usize = self.morph_pool[morph_uploads..]
                .iter()
                .map(|(capacity, _)| *capacity)
                .sum();
            if excess_bytes > 4 * 1024 * 1024 || self.morph_pool.len() > morph_uploads.max(16) {
                self.morph_pool.truncate(morph_uploads);
            }
        }
        let instances = &mut staging.uploads.meshes;
        let batches = &mut staging.containers.batches;
        let group_order = &mut staging.containers.group_order;
        group_order.extend(0..group_keys.len());
        if group_order.len() > 1 {
            let programs = self.programs.borrow();
            group_order.sort_unstable_by(|&a, &b| {
                let (ga, ma, sa) = &group_keys[a];
                let (gb, mb, sb) = &group_keys[b];
                self.cmp_geometry(*ga, *gb)
                    .then_with(|| self.cmp_material_key(&programs, ma, mb))
                    .then_with(|| sa.cmp(sb))
            });
        }
        for &slot in group_order.iter() {
            let (geometry, material, skin) = group_keys[slot];
            let start = instances.len() as u32;
            instances.extend_from_slice(&group_lists[slot]);
            batches.push(Batch {
                static_instances: None,
                casts_shadow: true,
                skin,
                material,
                material_slot: 0,
                blended: false,
                geometry,
                start,
                end: instances.len() as u32,
            });
        }
        let static_count = if presence.instance_set || !self.instance_sets.is_empty() {
            self.append_instance_sets(entities, &environment, batches)?
        } else {
            self.instance_set_receipts.clear();
            0
        };
        if presence.instance_burst {
            self.append_bursts(entities, &environment, instances, batches)?;
        } else {
            self.burst_receipts.clear();
        }
        #[cfg(feature = "allocation-tracing")]
        work.stage(4);
        let mut transparent_order: BorrowedVecLease<
            '_,
            particles::TransparentEntry<'static>,
            particles::TransparentEntry<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.transparent_order);
        for (depth, (geometry, material, skin, instance, entity, index)) in transparent.drain(..) {
            transparent_order.push(particles::TransparentEntry {
                depth,
                entity,
                index,
                item: particles::TransparentItem::Mesh(batches.len()),
            });
            let start = instances.len() as u32;
            instances.push(instance);
            batches.push(Batch {
                static_instances: None,
                casts_shadow: true,
                geometry,
                material,
                material_slot: 0,
                skin,
                blended: true,
                start,
                end: start + 1,
            });
        }
        for (index, particle) in particle_frame.billboards.iter().enumerate() {
            transparent_order.push(particles::TransparentEntry {
                depth: particle.depth,
                entity: particle.quad.entity,
                index: particle.quad.index,
                item: particles::TransparentItem::Particle(index),
            });
        }
        for (index, chunk) in trail_chunks
            .iter()
            .enumerate()
            .filter(|(_, chunk)| chunk.dimension == engine_features::TrailDimension::Billboard)
        {
            transparent_order.push(particles::TransparentEntry {
                depth: chunk.depth,
                entity: chunk.entity,
                index: chunk.serial,
                item: particles::TransparentItem::Trail(index),
            });
        }
        particles::sort_transparent(&mut transparent_order);
        let mut transparent_draws: BorrowedVecLease<
            '_,
            TransparentDraw<'static>,
            TransparentDraw<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.transparent_draws);
        let billboard_instances = &mut staging.uploads.billboards;
        billboard_instances.reserve(particle_frame.billboards.len());
        for entry in transparent_order.drain(..) {
            match entry.item {
                particles::TransparentItem::Trail(index) => {
                    let chunk = &trail_chunks[index];
                    if let Some(TransparentDraw::Trail(last)) = transparent_draws.last_mut()
                        && last.append(chunk)
                    {
                        continue;
                    }
                    transparent_draws.push(TransparentDraw::Trail(trails::Batch::new(chunk)));
                }
                particles::TransparentItem::Mesh(index) => {
                    transparent_draws.push(TransparentDraw::Mesh(index))
                }
                particles::TransparentItem::Particle(index) => {
                    let quad = &particle_frame.billboards[index].quad;
                    let start = billboard_instances.len() as u32;
                    billboard_instances.push(quad.instance);
                    if let Some(TransparentDraw::Particles(last)) = transparent_draws.last_mut()
                        && last.texture == quad.texture
                        && last.surface == quad.surface
                        && last.additive == quad.additive
                    {
                        last.end = start + 1;
                    } else {
                        transparent_draws.push(TransparentDraw::Particles(sprites::QuadBatch {
                            surface: quad.surface,
                            normal_texture: None,
                            texture: quad.texture,
                            linear: true,
                            additive: quad.additive,
                            start,
                            end: start + 1,
                        }));
                    }
                }
            }
        }
        let weighted = target.oit.is_some();
        if weighted {
            let gpu_triangles: u64 = if gpu_visible.is_empty() {
                0
            } else {
                entities
                    .iter()
                    .filter(|e| gpu_visible.binary_search(&e.id.as_str()).is_ok())
                    .filter_map(|e| {
                        e.gpu_particle_emitter.as_ref().map(|source| {
                            u64::from(
                                e.gpu_particle_state
                                    .as_ref()
                                    .and_then(|s| s.stream.as_ref())
                                    .map_or(source.count, |s| s.live_count()),
                            ) * 2
                        })
                    })
                    .sum()
            };
            let triangles: u64 = transparent_draws
                .iter()
                .map(|draw| match draw {
                    TransparentDraw::Mesh(index) => {
                        let batch = &batches[*index];
                        u64::from(self.geometry(&batch.geometry).count / 3)
                            * u64::from(batch.end - batch.start)
                    }
                    TransparentDraw::Particles(batch) => u64::from(batch.end - batch.start) * 2,
                    TransparentDraw::Trail(batch) => u64::from(batch.end - batch.start) / 3,
                })
                .sum::<u64>()
                + gpu_triangles;
            if triangles > 4096 {
                return Err(error(
                    "Weighted transparency exceeds 4096 transparent triangles per view",
                ));
            }
        }
        self.trail_batch_count = transparent_draws
            .iter()
            .filter(|draw| matches!(draw, TransparentDraw::Trail(_)))
            .count()
            + xy_draws
                .iter()
                .filter(|draw| matches!(draw, trails::XyDraw::Trail(_)))
                .count();
        self.particle_batch_count = transparent_draws
            .iter()
            .filter(|draw| matches!(draw, TransparentDraw::Particles(_)))
            .count();
        if billboard_instances.len() > self.particle_capacity {
            self.particle_capacity = billboard_instances.len().next_power_of_two();
            self.particle_buffer =
                sprites_gpu::instance_buffer(&self.device, self.particle_capacity);
        }
        if !billboard_instances.is_empty() {
            self.queue.write_buffer(
                &self.particle_buffer,
                0,
                bytemuck::cast_slice(billboard_instances),
            );
        }
        #[cfg(feature = "allocation-tracing")]
        work.stage(5);
        let mut resolve_sprite_material = |surface: Option<&engine_model::SurfaceDefinition>,
                                           normal: Option<&str>|
         -> Result<usize, RenderError> {
            let normal_id = match normal {
                Some(id) => Some(
                    self.textures
                        .get_id(id)
                        .ok_or_else(|| texture_not_loaded_error(id))?,
                ),
                None => None,
            };
            let cache_key = (
                surface.map(|s| s as *const engine_model::SurfaceDefinition as usize),
                normal_id,
            );
            if let Some(&idx) = sprite_material_cache.get(&cache_key) {
                sprite_material_used[idx] = true;
                return Ok(idx);
            }
            let key = self.sprite_material(surface, normal)?;
            let idx = sprite_materials.len();
            sprite_materials.push(key);
            sprite_material_used.push(true);
            sprite_material_cache.insert(cache_key, idx);
            Ok(idx)
        };
        let xy_materials = &mut staging.containers.xy_materials;
        for draw in xy_draws.iter() {
            let idx = match draw {
                trails::XyDraw::Quads(batch) => {
                    resolve_sprite_material(batch.surface, batch.normal_texture)?
                }
                trails::XyDraw::Trail(batch) => resolve_sprite_material(batch.surface, None)?,
            };
            xy_materials.push(idx);
        }
        let cutout_materials = &mut staging.containers.cutout_materials;
        for batch in cutout_batches.iter() {
            cutout_materials.push(resolve_sprite_material(
                batch.surface,
                batch.normal_texture,
            )?);
        }
        let transparent_materials = &mut staging.containers.transparent_materials;
        for draw in transparent_draws.iter() {
            let idx = match draw {
                TransparentDraw::Mesh(_) => None,
                TransparentDraw::Particles(batch) => {
                    Some(resolve_sprite_material(batch.surface, None)?)
                }
                TransparentDraw::Trail(batch) => {
                    Some(resolve_sprite_material(batch.surface, None)?)
                }
            };
            transparent_materials.push(idx);
        }
        let material_keys = &mut staging.containers.material_keys;
        material_keys.extend(batches.iter().map(|batch| batch.material));
        material_keys.extend(
            sprite_materials
                .iter()
                .zip(sprite_material_used.iter())
                .filter(|&(_, used)| *used)
                .map(|(&key, _)| key),
        );
        let post_materials = &mut staging.containers.post_materials;
        self.fill_post_materials(settings, post_materials)?;
        material_keys.extend(post_materials.iter().copied());
        self.admit_materials(material_keys)?;
        for batch in batches.iter_mut() {
            batch.material_slot = self.materials.slot(&batch.material);
        }
        let sprite_material_slots = &mut staging.containers.sprite_material_slots;
        for (key, &used) in sprite_materials.iter().zip(sprite_material_used.iter()) {
            sprite_material_slots.push(if used { self.materials.slot(key) } else { 0 });
        }
        let post_material_slots = &mut staging.containers.post_material_slots;
        for key in post_materials.iter() {
            post_material_slots.push(self.materials.slot(key));
        }
        if instances.len() > 50_000 {
            return Err(error(
                "Renderer exceeds the 50,000 primitive-instance budget",
            ));
        }
        self.mesh_instance_count = instances.len() + static_count;
        self.mesh_batch_count = batches.len();
        if instances.len() > self.instance_capacity {
            self.instance_capacity = instances.len().next_power_of_two();
            self.instance_buffer = instance_buffer(&self.device, self.instance_capacity);
        }
        if !instances.is_empty() {
            self.queue
                .write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(instances));
        }
        let (mut lights, light_count) = if presence.light {
            lighting::extract(entities).map_err(error)?
        } else {
            ([lighting::LightUniform::default(); lighting::MAX_LIGHTS], 0)
        };
        let local_plan = if light_count > 0 {
            local_shadows::plan(entities, &mut lights).map_err(error)?
        } else {
            local_shadows::Plan {
                projections: [Mat4::IDENTITY.to_cols_array_2d(); local_shadows::MAX_FACES],
                faces: 0,
            }
        };
        self.local_shadow_faces = if self.shadows { local_plan.faces } else { 0 };
        // The shadow maps exist from the first frame that samples them.
        let directional_size = self.directional_shadow_size(self.shadow_settings.as_ref());
        let casters = batches
            .iter()
            .any(|batch| !batch.blended && batch.casts_shadow);
        // An authored box is fixed in the world; without one the box refits to the
        // scene every frame. Skip scene_bounds entirely when no directional shadows cast.
        let light_projection = if !(self.shadows && casters) {
            Mat4::IDENTITY
        } else if let Some(shadow) = &self.shadow_settings {
            stability::authored_projection(shadow, self.light_direction)
        } else {
            let (min, max) = self.scene_bounds_iter(
                entities
                    .iter()
                    .filter(|e| !(exclude_view_textures && e.view_texture.is_some()))
                    .chain(&mesh_particles),
            );
            let center = (min + max) * 0.5;
            let radius = ((max - min).length() * 0.5).max(2.);
            let light_eye = center + self.light_direction * (radius * 2. + 10.);
            let light_up = if self.light_direction.y.abs() > 0.98 {
                Vec3::Z
            } else {
                Vec3::Y
            };
            Mat4::orthographic_rh(-radius, radius, -radius, radius, 0.1, radius * 4. + 20.)
                * Mat4::look_at_rh(light_eye, center, light_up)
        };
        self.ensure_shadow_targets(
            (self.shadows && casters).then_some(directional_size),
            self.local_shadow_faces > 0,
        );
        self.note_shadow_frame(self.shadow_settings.is_some(), directional_size);
        self.light_count = light_count;
        let uniforms = Uniforms {
            lights_info: [light_count as f32, 0., self.presentation_time, 0.],
            lights,
            local_projections: local_plan.projections,
            view_projection: self.view_projection.to_cols_array_2d(),
            light_projection: light_projection.to_cols_array_2d(),
            eye: self.effective_camera().eye().extend(1.).to_array(),
            light_direction: self.light_direction.extend(0.).to_array(),
            light_color: self.light_color.extend(0.).to_array(),
            ambient_exposure: self.ambient.extend(self.exposure).to_array(),
            fog_color_density: self.fog_color.extend(self.fog_density).to_array(),
            settings: [
                1. / directional_size as f32,
                0., // All scene blending happens in the sRGB offscreen target's linear space.
                if self.shadows { 1. } else { 0. },
                1. / self.shadow_size as f32,
            ],
        };
        self.queue
            .write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&uniforms));
        if lighting2d_active {
            let lighting2d = staging
                .containers
                .lighting2d_scratch
                .as_deref()
                .expect("active lighting2d scratch");
            let unchanged = self
                .lighting2d_uploaded
                .as_deref()
                .is_some_and(|prev| bytemuck::bytes_of(prev) == bytemuck::bytes_of(lighting2d));
            if !unchanged {
                self.queue
                    .write_buffer(&self.lighting2d_buffer, 0, bytemuck::bytes_of(lighting2d));
                if let Some(cached) = self.lighting2d_uploaded.as_deref_mut() {
                    *cached = *lighting2d;
                } else {
                    self.lighting2d_uploaded = Some(Box::new(*lighting2d));
                }
                #[cfg(test)]
                {
                    self.lighting2d_uploads += 1;
                }
            }
            self.lighting2d_counts = [
                lighting2d.ambient_count[3] as usize,
                lighting2d.counts[1] as usize,
                lighting2d.counts[0] as usize,
            ];
        } else {
            if self.lighting2d_uploaded.is_some() {
                let default_lighting2d = lighting2d::Uniforms::default();
                self.queue.write_buffer(
                    &self.lighting2d_buffer,
                    0,
                    bytemuck::bytes_of(&default_lighting2d),
                );
                self.lighting2d_uploaded = None;
                #[cfg(test)]
                {
                    self.lighting2d_uploads += 1;
                }
            }
            self.lighting2d_counts = [0; 3];
        }
        let lines = &mut staging.containers.lines;
        let grid_count = self.fill_editor_lines(entities, exclude_view_textures, lines);
        // This legacy bound applies only to editor grid/selection controls.
        // Explicit runtime diagnostics are admitted separately and never truncated.
        if lines.len() > 4096 {
            lines.truncate(4096);
        }
        let editor_count = lines.len() as u32;
        let extracted_debug;
        let debug = match pre_debug {
            Some(frame) => frame,
            None => {
                extracted_debug = debug::extract(entities).map_err(error)?;
                &extracted_debug
            }
        };
        lines.extend_from_slice(&debug.depth);
        let debug_depth_end = lines.len() as u32;
        lines.extend_from_slice(&debug.overlay);
        if !lines.is_empty() {
            self.queue
                .write_buffer(&self.line_buffer, 0, bytemuck::cast_slice(lines));
        }
        // The scene target decodes/encodes sRGB around blending on both browser backends.
        let clear_channel = |value: f64| {
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Scene frame"),
            });
        if self.shadows && (casters || self.shadow_depth_dirty) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Directional shadow depth"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if casters {
                let mut state = BatchPassState::default();
                pass.set_bind_group(0, &self.camera_group, &[]);
                for batch in batches
                    .iter()
                    .filter(|batch| !batch.blended && batch.casts_shadow)
                {
                    self.draw_geometry_batch_stateful(&mut pass, batch, true, &mut state);
                }
                self.shadow_depth_dirty = true;
            } else {
                self.shadow_depth_dirty = false;
            }
        }
        if self.shadows && self.local_shadow_faces > 0 && (casters || self.local_shadow_depth_dirty)
        {
            if casters {
                // Each face owns a persistent uniform buffer so queue writes never
                // alias across faces within one command buffer.
                while self.local_shadow_uniforms.len() < self.local_shadow_faces {
                    let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Local shadow face camera"),
                        size: std::mem::size_of::<Uniforms>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("Local shadow face binding"),
                        layout: &self.camera_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: buffer.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: self.lighting2d_buffer.as_entire_binding(),
                            },
                        ],
                    });
                    self.local_shadow_uniforms.push((buffer, group));
                }
                for (index, projection) in local_plan
                    .projections
                    .iter()
                    .take(self.local_shadow_faces)
                    .enumerate()
                {
                    let mut face_uniforms = uniforms;
                    face_uniforms.light_projection = *projection;
                    self.queue.write_buffer(
                        &self.local_shadow_uniforms[index].0,
                        0,
                        bytemuck::bytes_of(&face_uniforms),
                    );
                }
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Point, spot and rectangular shadow atlas"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.local_shadow_depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if casters {
                let mut state = BatchPassState::default();
                let size = (self.shadow_size / local_shadows::ATLAS_COLUMNS) as f32;
                for (index, (_, group)) in self
                    .local_shadow_uniforms
                    .iter()
                    .take(self.local_shadow_faces)
                    .enumerate()
                {
                    pass.set_viewport(
                        (index as u32 % 4) as f32 * size,
                        (index as u32 / 4) as f32 * size,
                        size,
                        size,
                        0.,
                        1.,
                    );
                    pass.set_bind_group(0, group, &[]);
                    for batch in batches
                        .iter()
                        .filter(|batch| !batch.blended && batch.casts_shadow)
                    {
                        self.draw_geometry_batch_stateful(&mut pass, batch, true, &mut state);
                    }
                }
                self.local_shadow_depth_dirty = true;
            } else {
                self.local_shadow_depth_dirty = false;
            }
        }
        target.soft.update(
            &self.queue,
            &self.effective_camera(),
            target.size,
            self.soft_depth_projection(target.size),
        );
        let soft_group = &target.soft.group;
        if let Some(outlines) = &target.outline {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Opaque outline packed-depth and identity prepass"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: &target.soft_depth,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &outlines.ids,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                    // Crease lines: the facing normal, cleared to the +z octahedral centre.
                    outlines
                        .normals
                        .as_ref()
                        .map(|view| wgpu::RenderPassColorAttachment {
                            view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                ][..if outlines.normals.is_some() { 3 } else { 2 }],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, target.size);
            pass.set_bind_group(0, &self.camera_group, &[]);
            pass.set_bind_group(1, &self.shadow_group, &[]);
            let mut state = BatchPassState::default();
            for batch in batches.iter().filter(|batch| !batch.blended) {
                self.draw_outline_batch_stateful(
                    &mut pass,
                    batch,
                    outlines.normals.is_some(),
                    &mut state,
                );
            }
            self.draw_cutout_prepass(&mut pass, &cutout_batches, outlines.normals.is_some());
            self.outline_pass_count += 1;
        } else if target.effects.is_some()
            || trail_needs_soft_depth
            || particle_instances.iter().any(|p| p.soft_distance > 0.)
            || (!gpu_visible.is_empty()
                && entities.iter().any(|e| {
                    gpu_visible.binary_search(&e.id.as_str()).is_ok()
                        && e.gpu_particle_emitter.as_ref().is_some_and(|source| {
                            source.soft_distance > 0.
                                && e.gpu_particle_state
                                    .as_ref()
                                    .and_then(|s| s.stream.as_ref())
                                    .map_or(source.count, |s| s.live_count())
                                    > 0
                        })
                }))
        {
            // Reuse opaque geometry, mask/program discard, skin and LOD with packed depth output.
            // A color texture avoids unsupported noncomparison depth sampling on WebGL.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Opaque particle intersection depth"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.soft_depth,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, target.size);
            pass.set_bind_group(0, &self.camera_group, &[]);
            pass.set_bind_group(1, &self.shadow_group, &[]);
            let mut state = BatchPassState::default();
            for batch in batches.iter().filter(|batch| !batch.blended) {
                self.draw_mesh_batch_stateful(&mut pass, batch, true, None, &mut state);
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Lit scene and editor overlays"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.scene,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear_channel(f64::from(self.clear_color[0])),
                            g: clear_channel(f64::from(self.clear_color[1])),
                            b: clear_channel(f64::from(self.clear_color[2])),
                            a: 1.,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, target.size);
            // The editor grid is a background reference. Draw it first without depth writes so
            // opaque geometry covers it consistently, including low-precision WebGL depth paths.
            if grid_count > 0 {
                pass.set_pipeline(&self.scene_pipelines().grid);
                pass.set_bind_group(0, &self.camera_group, &[]);
                pass.set_vertex_buffer(0, self.line_buffer.slice(..));
                pass.draw(0..grid_count, 0..1);
            }
            if batches.iter().any(|batch| !batch.blended) {
                pass.set_bind_group(0, &self.camera_group, &[]);
                pass.set_bind_group(1, &self.shadow_group, &[]);
                let mut state = BatchPassState::default();
                for batch in batches.iter().filter(|batch| !batch.blended) {
                    self.draw_mesh_batch_stateful(&mut pass, batch, false, None, &mut state);
                }
            }
            self.draw_cutout_color(
                &mut pass,
                &cutout_batches,
                cutout_materials,
                sprite_materials,
                sprite_material_slots,
                soft_group,
            );
        }
        if let Some(outlines) = &target.outline {
            let params = outline::Params::new(
                self.render_cache
                    .borrow()
                    .presentation_config
                    .pixel
                    .as_ref()
                    .map(|pixel| &pixel.outlines),
                // The raster projection with the viewport it was drawn into.
                self.view_projection,
                self.world_viewport(target.size),
                &self.render_camera,
            );
            self.post_passes.outline.draw(
                &self.queue,
                &mut encoder,
                outlines,
                &target.scene,
                &self.outline_frame,
                &params,
                self.active_accumulation,
            );
            self.outline_params = Some(params);
            self.outline_pass_count += 1;
        }
        if presence.gpu_particles {
            self.compute_gpu_particles(&mut encoder, entities, &gpu_visible)?;
        } else {
            self.gpu_particle_receipts.clear();
        }
        if let Some(targets) = &target.oit {
            // WebGL lacks independent MRT blending. Separate passes implement
            // exactly the same equations without requiring that downlevel flag.
            for (phase, view, clear) in [
                (
                    oit::Phase::Accumulation,
                    &targets.accumulation,
                    wgpu::Color::TRANSPARENT,
                ),
                (
                    oit::Phase::Revealage,
                    &targets.revealage,
                    wgpu::Color::WHITE,
                ),
            ] {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Weighted transparent accumulation/revealage"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(clear),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &target.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                self.set_world_viewport(&mut pass, target.size);
                pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
                for (draw, &material_index) in
                    transparent_draws.iter().zip(transparent_materials.iter())
                {
                    if !draw.additive() {
                        let (material, material_slot) = match (draw, material_index) {
                            (TransparentDraw::Mesh(index), _) => {
                                (&batches[*index].material, batches[*index].material_slot)
                            }
                            (_, Some(idx)) => (&sprite_materials[idx], sprite_material_slots[idx]),
                            (_, None) => unreachable!(),
                        };
                        self.draw_transparent(
                            &mut pass,
                            draw,
                            batches,
                            material,
                            material_slot,
                            soft_group,
                            Some(phase),
                        );
                    }
                }
                self.draw_gpu_particles(
                    &mut pass,
                    entities,
                    &gpu_visible,
                    soft_group,
                    Some(phase),
                    false,
                );
            }
            self.oit
                .as_ref()
                .unwrap()
                .resolve(&self.device, &mut encoder, target, self.active_hdr);
        }
        let has_sorted_pass_draws = !xy_draws.is_empty()
            || !gpu_visible.is_empty()
            || transparent_draws
                .iter()
                .any(|draw| !weighted || draw.additive());
        if has_sorted_pass_draws {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Sorted or additive transparency and XY overlays"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.scene,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, target.size);
            pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
            for (draw, &material_index) in
                transparent_draws.iter().zip(transparent_materials.iter())
            {
                if !weighted || draw.additive() {
                    let (material, material_slot) = match (draw, material_index) {
                        (TransparentDraw::Mesh(index), _) => {
                            (&batches[*index].material, batches[*index].material_slot)
                        }
                        (_, Some(idx)) => (&sprite_materials[idx], sprite_material_slots[idx]),
                        (_, None) => unreachable!(),
                    };
                    self.draw_transparent(
                        &mut pass,
                        draw,
                        batches,
                        material,
                        material_slot,
                        soft_group,
                        None,
                    );
                }
            }
            let mut xy_quad_pipeline: Option<(Option<interner::ProgramId>, bool)> = None;
            let mut xy_quad_material_slot: Option<usize> = None;
            let mut xy_quad_shared_bound = false;
            for (draw, &material_index) in xy_draws.drain(..).zip(xy_materials.iter()) {
                let material = &sprite_materials[material_index];
                let material_slot = sprite_material_slots[material_index];
                let trails::XyDraw::Quads(batch) = draw else {
                    if let trails::XyDraw::Trail(batch) = draw {
                        self.draw_trail_batch(
                            &mut pass,
                            &batch,
                            material,
                            material_slot,
                            soft_group,
                            None,
                        );
                        xy_quad_pipeline = None;
                        xy_quad_material_slot = None;
                        xy_quad_shared_bound = false;
                    }
                    continue;
                };
                let pipeline_key = (material.program, batch.additive);
                if xy_quad_pipeline != Some(pipeline_key) {
                    if let Some(id) = material.program {
                        let programs = self.programs.borrow();
                        let program = programs.programs.by_id(id).surface();
                        let color = if self.active_hdr {
                            program.hdr.as_ref().unwrap_or(&program.ldr)
                        } else {
                            &program.ldr
                        };
                        pass.set_pipeline(if batch.additive {
                            &color.sprite_additive
                        } else {
                            &color.sprite
                        });
                    } else {
                        pass.set_pipeline(if batch.additive {
                            &self.scene_pipelines().additive_sprites
                        } else {
                            &self.scene_pipelines().sprites
                        });
                    }
                    xy_quad_pipeline = Some(pipeline_key);
                }
                if !xy_quad_shared_bound {
                    pass.set_bind_group(0, &self.camera_group, &[]);
                    pass.set_bind_group(3, soft_group, &[]);
                    pass.set_vertex_buffer(0, self.sprite_buffer.slice(..));
                    xy_quad_shared_bound = true;
                }
                pass.set_bind_group(1, self.quad_texture(&batch), &[]);
                if xy_quad_material_slot != Some(material_slot) {
                    pass.set_bind_group(2, &self.materials.binding(material_slot).group, &[]);
                    xy_quad_material_slot = Some(material_slot);
                }
                pass.draw(0..6, batch.start..batch.end);
            }
            self.draw_gpu_particles(
                &mut pass,
                entities,
                &gpu_visible,
                soft_group,
                None,
                weighted,
            );
        }
        if let Some(effects) = &target.effects {
            self.queue.write_buffer(
                &effects.settings,
                0,
                bytemuck::cast_slice(&[self.presentation_time, 0., 0., 0.]),
            );
            let programs = self.programs.borrow();
            for (index, (material, &material_slot)) in post_materials
                .iter()
                .zip(post_material_slots.iter())
                .enumerate()
            {
                let program = programs
                    .programs
                    .by_id(material.program.unwrap())
                    .post
                    .as_ref()
                    .expect("post domain was admitted");
                let pipeline = if self.active_hdr {
                    program.hdr.as_ref().unwrap_or(&program.ldr)
                } else {
                    &program.ldr
                };
                effects.encode(
                    &mut encoder,
                    pipeline,
                    &self.materials.binding(material_slot).group,
                    index,
                    post_materials.len(),
                );
            }
            self.post_pass_count += post_materials.len();
        }
        self.post_pass_count += self.post_passes.tone.process(
            &self.queue,
            &mut encoder,
            &target.post,
            settings,
            self.exposure,
            self.active_hdr,
            self.grade.as_ref(),
        );
        let has_overlay_lines = debug_depth_end > editor_count
            || editor_count > grid_count
            || (lines.len() as u32) > debug_depth_end;
        if has_overlay_lines {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Editor overlays after tone mapping"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target.output(settings.fxaa),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            self.set_world_viewport(&mut pass, target.size);
            pass.set_vertex_buffer(0, self.line_buffer.slice(..));
            pass.set_bind_group(0, &self.camera_group, &[]);
            if debug_depth_end > editor_count {
                pass.set_pipeline(&self.debug_depth_pipeline);
                pass.draw(editor_count..debug_depth_end, 0..1);
            }
            pass.set_pipeline(&self.overlay_pipeline);
            if editor_count > grid_count {
                pass.draw(grid_count..editor_count, 0..1);
            }
            if lines.len() as u32 > debug_depth_end {
                pass.draw(debug_depth_end..lines.len() as u32, 0..1);
            }
        }
        self.queue.submit([encoder.finish()]);
        Ok(())
    }
    fn fill_editor_lines(
        &self,
        entities: &[RenderEntity],
        exclude_view_textures: bool,
        lines: &mut Vec<LineVertex>,
    ) -> u32 {
        lines.clear();
        if self.grid {
            let height = if self.camera.perspective {
                self.camera.distance
            } else {
                self.camera.ortho_height
            };
            let unit = 10f32.powf((height / 12.).max(0.01).log10().floor());
            let extent = unit * 20.;
            let center = Vec3::new(
                (self.camera.target.x / unit).floor() * unit,
                0.,
                (if self.camera.flat_2d {
                    self.camera.target.y
                } else {
                    self.camera.target.z
                } / unit)
                    .floor()
                    * unit,
            );
            for i in -20..=20 {
                let offset = i as f32 * unit;
                let x = center.x + offset;
                let z = center.z + offset;
                let a = if (x / unit).round() as i32 % 5 == 0 {
                    [0.13, 0.17, 0.22]
                } else {
                    [0.075, 0.10, 0.14]
                };
                let b = if (z / unit).round() as i32 % 5 == 0 {
                    [0.13, 0.17, 0.22]
                } else {
                    [0.075, 0.10, 0.14]
                };
                line(
                    lines,
                    Vec3::new(x, -0.002, center.z - extent),
                    Vec3::new(x, -0.002, center.z + extent),
                    if x.abs() < unit * 0.01 {
                        [0.12, 0.23, 0.38]
                    } else {
                        a
                    },
                );
                line(
                    lines,
                    Vec3::new(center.x - extent, -0.002, z),
                    Vec3::new(center.x + extent, -0.002, z),
                    if z.abs() < unit * 0.01 {
                        [0.38, 0.12, 0.12]
                    } else {
                        b
                    },
                );
            }
        }
        if self.camera.flat_2d {
            for vertex in lines.iter_mut() {
                vertex.position = [vertex.position[0], vertex.position[2], -0.002];
            }
        }
        let grid_count = lines.len() as u32;
        if self.selected.is_empty() {
            return grid_count;
        }
        if let Some(entity) = entities.iter().find(|e| {
            e.id == self.selected
                && e.active
                && !(exclude_view_textures && e.view_texture.is_some())
        }) {
            if let Some((min, max)) = self.bounds(entity) {
                let points = corners(min, max).map(|p| entity_matrix(entity).transform_point3(p));
                for (a, b) in [
                    (0, 1),
                    (0, 2),
                    (0, 4),
                    (1, 3),
                    (1, 5),
                    (2, 3),
                    (2, 6),
                    (3, 7),
                    (4, 5),
                    (4, 6),
                    (5, 7),
                    (6, 7),
                ] {
                    line(lines, points[a], points[b], [1., 0.59, 0.12]);
                }
            }
            if self.gizmos {
                let origin = Vec3::from_array(entity.translation);
                let size = self.gizmo_scale(origin);
                for (axis, color, side) in [
                    (Vec3::X, [1., 0.15, 0.1], Vec3::Y),
                    (Vec3::Y, [0.2, 0.95, 0.3], Vec3::X),
                    (Vec3::Z, [0.2, 0.5, 1.], Vec3::Y),
                ] {
                    let tip = origin + axis * size;
                    line(lines, origin, tip, color);
                    line(
                        lines,
                        tip,
                        tip - axis * size * 0.18 + side * size * 0.07,
                        color,
                    );
                    line(
                        lines,
                        tip,
                        tip - axis * size * 0.18 - side * size * 0.07,
                        color,
                    );
                }
            }
        }
        grid_count
    }
}

fn finite_pair(x: f32, y: f32) -> Result<(), RenderError> {
    if !x.is_finite() || !y.is_finite() || x.abs() > 100_000. || y.abs() > 100_000. {
        Err(error("Coordinates must be finite and bounded"))
    } else {
        Ok(())
    }
}
fn parse_vector(json: &str) -> Result<Vec3, RenderError> {
    let value = serde_json::from_str(json).map_err(error)?;
    camera::vector(&value).map_err(error)
}

fn corners(min: Vec3, max: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|i| {
        Vec3::new(
            if i & 1 == 0 { min.x } else { max.x },
            if i & 2 == 0 { min.y } else { max.y },
            if i & 4 == 0 { min.z } else { max.z },
        )
    })
}
fn line(lines: &mut Vec<LineVertex>, a: Vec3, b: Vec3, color: [f32; 3]) {
    lines.extend([
        LineVertex {
            position: a.to_array(),
            color,
        },
        LineVertex {
            position: b.to_array(),
            color,
        },
    ]);
}
fn ray_bounds(o: Vec3, d: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
    let mut near = 0f32;
    let mut far = f32::INFINITY;
    for axis in 0..3 {
        if d[axis].abs() < 1e-8 {
            if o[axis] < min[axis] || o[axis] > max[axis] {
                return None;
            }
        } else {
            let a = (min[axis] - o[axis]) / d[axis];
            let b = (max[axis] - o[axis]) / d[axis];
            near = near.max(a.min(b));
            far = far.min(a.max(b));
        }
    }
    if far >= near { Some(near) } else { None }
}
fn ray_sphere(o: Vec3, d: Vec3) -> Option<f32> {
    let a = d.length_squared();
    let b = o.dot(d);
    let c = o.length_squared() - 0.25;
    let disc = b * b - a * c;
    if disc < 0.0 || a < 1e-12 {
        return None;
    }
    let first = (-b - disc.sqrt()) / a;
    let second = (-b + disc.sqrt()) / a;
    if first >= 0.0 {
        Some(first)
    } else if second >= 0.0 {
        Some(second)
    } else {
        None
    }
}
fn instance_buffer(device: &wgpu::Device, count: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Scene instance transforms and materials"),
        size: (count * std::mem::size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
fn texture_view(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    sampled: bool,
    label: &str,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | if sampled {
                    wgpu::TextureUsages::TEXTURE_BINDING
                } else {
                    wgpu::TextureUsages::empty()
                },
            view_formats: &[],
        })
        .create_view(&Default::default())
}
#[cold]
#[inline(never)]
fn missing_asset_error(kind: &str, id: &str, state: &str) -> RenderError {
    error(format!("{kind} {id} {state}"))
}

#[cold]
#[inline(never)]
fn texture_not_loaded_error(id: &str) -> RenderError {
    missing_asset_error(
        "Texture asset",
        id,
        "is not loaded. Import PNG/JPEG bytes before drawing.",
    )
}

#[cold]
#[inline(never)]
fn diagnostics_error(diagnostics: Vec<engine_assets::MaterialProgramDiagnostic>) -> RenderError {
    error(serde_json::to_string(&diagnostics).unwrap_or_default())
}

#[cold]
#[inline(never)]
fn unsupported_srgb_accumulation_error(name: &str) -> RenderError {
    error(format!(
        "{name} are not available with an rgba8unorm_srgb scene (pixel mode, hdr off, tone_mapping none); use hdr auto or tone_mapping aces"
    ))
}

#[cold]
#[inline(never)]
fn missing_uv_error(id: &str, primitive: usize, tex_coord: u32) -> RenderError {
    error(format!(
        "Mesh {id} primitive {primitive} is missing UV{tex_coord} for a mapped material"
    ))
}

fn sha256_matches_hex(bytes: &[u8], hex: &str) -> bool {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let hex = hex.as_bytes();
    if hex.len() != 64 {
        return false;
    }
    let digest = Sha256::digest(bytes);
    for (i, &byte) in digest.iter().enumerate() {
        if hex[i * 2] != HEX[(byte >> 4) as usize] || hex[i * 2 + 1] != HEX[(byte & 0x0f) as usize]
        {
            return false;
        }
    }
    true
}

fn mesh(
    device: &wgpu::Device,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    color: [f32; 3],
    roughness: f32,
    metallic: f32,
) -> Mesh {
    Mesh {
        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mesh vertices"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        }),
        indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mesh indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        }),
        count: indices.len() as u32,
        local_bounds: skin::bounds(vertices.iter().map(|v| Vec3::from_array(v.position))).unwrap(),
        cpu_vertices: vertices,
        morph_targets: Vec::new(),
        morph_weights: Vec::new(),
        node: None,
        source_world: Mat4::IDENTITY,
        triangles: indices,
        color,
        roughness,
        metallic,
        color_texture: None,
        normal_texture: None,
        metallic_roughness_texture: None,
        emissive_texture: None,
        occlusion_texture: None,
        has_uv1: false,
        features: material::Values::default(),
        material_name: None,
        has_uv: true,
    }
}
/// Each draw owns a distinct palette until all passes of the current view finish.
/// Pooled buffers use `COPY_DST` so subsequent views update them via `queue.write_buffer`.
fn skin_binding(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    palette: &skin::Palette,
) -> SkinBinding {
    let matrices: [[[f32; 4]; 4]; engine_assets::MAX_JOINTS] =
        std::array::from_fn(|i| palette[i].to_cols_array_2d());
    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("Reusable actor skin palette"),
        contents: bytemuck::cast_slice(&matrices),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Actor skin binding"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buffer.as_entire_binding(),
        }],
    });
    SkinBinding { buffer, group }
}
fn geometry_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    shadow: bool,
    blended: bool,
) -> wgpu::RenderPipeline {
    geometry_pipeline_kind(device, shader, layout, format, shadow, blended, false)
}
fn geometry_pipeline_kind(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    shadow: bool,
    blended: bool,
    soft: bool,
) -> wgpu::RenderPipeline {
    geometry_pipeline_mode(
        device,
        shader,
        layout,
        format,
        if shadow {
            GeometryPass::Shadow
        } else if soft {
            GeometryPass::Soft
        } else if blended {
            GeometryPass::Blend
        } else {
            GeometryPass::Opaque
        },
    )
}
#[derive(Clone, Copy, PartialEq)]
enum GeometryPass {
    Opaque,
    Blend,
    Shadow,
    Soft,
    Outline,
    OutlineNormals,
    Oit(oit::Phase),
}
fn geometry_pipeline_mode(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    mode: GeometryPass,
) -> wgpu::RenderPipeline {
    let shadow = mode == GeometryPass::Shadow;
    let blended = mode == GeometryPass::Blend || matches!(mode, GeometryPass::Oit(_));
    let soft = mode == GeometryPass::Soft;
    // Packed depth, identity and, for crease lines, the octahedral normal.
    let outline_target = Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    });
    let outline_targets = [
        outline_target.clone(),
        outline_target.clone(),
        outline_target,
    ];
    let targets = [Some(wgpu::ColorTargetState {
        format,
        blend: blended.then_some(wgpu::BlendState::ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let oit_targets = if let GeometryPass::Oit(phase) = mode {
        Some(oit::color_targets(phase))
    } else {
        None
    };
    let vertex_attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,11=>Float32x2,12=>Uint16x4,13=>Float32x4,14=>Float32x4,15=>Float32x2];
    let instance_attributes = wgpu::vertex_attr_array![2=>Float32x4,3=>Float32x4,4=>Float32x4,5=>Float32x4,6=>Float32x4,7=>Float32x4,8=>Float32x4,9=>Float32x4,10=>Float32x4];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if shadow {
            "Shadow caster pipeline"
        } else {
            "GGX scene pipeline"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(if shadow {
                "_engine_vertex_shadow"
            } else {
                "_engine_vertex_main"
            }),
            compilation_options: Default::default(),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex_attributes,
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance_attributes,
                }),
            ],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(if shadow {
                "_engine_fragment_shadow"
            } else if mode == GeometryPass::Oit(oit::Phase::Accumulation) {
                "_engine_fragment_oit"
            } else if mode == GeometryPass::Oit(oit::Phase::Revealage) {
                "_engine_fragment_reveal"
            } else if mode == GeometryPass::Outline {
                "_engine_fragment_outline_depth"
            } else if mode == GeometryPass::OutlineNormals {
                "_engine_fragment_outline_normal_depth"
            } else if soft {
                "_engine_fragment_soft_depth"
            } else {
                "_engine_fragment_main"
            }),
            compilation_options: Default::default(),
            targets: if mode == GeometryPass::Outline {
                &outline_targets[..2]
            } else if mode == GeometryPass::OutlineNormals {
                &outline_targets
            } else if shadow {
                &[]
            } else if let Some(targets) = &oit_targets {
                targets
            } else {
                &targets
            },
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: if shadow {
                wgpu::TextureFormat::Depth32Float
            } else {
                wgpu::TextureFormat::Depth24Plus
            },
            depth_write_enabled: Some(!blended),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: if shadow {
                wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.,
                    clamp: 0.,
                }
            } else {
                Default::default()
            },
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
fn line_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    overlay: bool,
) -> wgpu::RenderPipeline {
    line_pipeline_fn(device, shader, layout, format, overlay)
}
fn line_pipeline_fn(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    overlay: bool,
) -> wgpu::RenderPipeline {
    let attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if overlay {
            "Selection and transform axes"
        } else {
            "World grid"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("_engine_vertex_line"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<LineVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("_engine_fragment_line"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth24Plus,
            depth_write_enabled: Some(false),
            depth_compare: Some(if overlay {
                wgpu::CompareFunction::Always
            } else {
                // Equal quantized depth belongs to the opaque scene surface, not the editor grid.
                wgpu::CompareFunction::Less
            }),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn overlay_signature(width: u32, height: u32, rgba: &[u8]) -> (u32, u32, u64, u64) {
    // Two independent 64-bit mixing lanes over 8-byte chunks: fast single-pass
    // change detection for skipping redundant full-frame UI texture uploads.
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325 ^ u64::from(width) ^ (u64::from(height) << 32);
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4 ^ (rgba.len() as u64);
    let (chunks, remainder) = rgba.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_le_bytes(*chunk);
        h1 = (h1 ^ word).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = (h2.rotate_left(13) ^ word).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    for &byte in remainder {
        h1 = (h1 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = (h2.rotate_left(7) ^ u64::from(byte)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    (width, height, h1, h2)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "renderer_tests.rs"]
mod tests;

#[cfg(all(test, feature = "native"))]
mod capabilities_parity_tests {
    use super::*;

    #[test]
    fn capabilities_json_reports_static_and_active_pipeline_fields() {
        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([160, 120]))
            .expect("native offscreen renderer");
        let initial: serde_json::Value =
            serde_json::from_str(&renderer.capabilities_json()).expect("valid initial JSON");
        assert_eq!(initial["debug_draw"]["component"], engine_model::DEBUG_DRAW);
        assert_eq!(initial["offscreen_capture"]["headless"], true);
        assert_eq!(
            initial["camera_modes"],
            serde_json::json!(["perspective", "orthographic", "2d"])
        );
        pollster::block_on(
            renderer
                .configure_render_pipeline(
                    r#"{"post":{"exposure":1.25},"views":[{"id":"inset","size":[64,64],"rect":[0.5,0.5,0.4,0.4],"opacity":1.0,"camera":{"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":3}}]}"#,
                )
                .expect("admission"),
        )
        .expect("configure");
        let active: serde_json::Value =
            serde_json::from_str(&renderer.capabilities_json()).expect("valid active JSON");
        assert_eq!(
            active["render_pipeline"]["max_active_target_bytes"],
            post::MAX_TARGET_BYTES
        );
        assert_eq!(active["render_pipeline"]["max_secondary_views"], 4);
        assert!(active["tone"].is_object());
        assert!(active["pixel"].is_object());
    }

    #[test]
    fn select_present_mode_honors_supported_modes_and_falls_back_to_fifo() {
        let fifo_only = [wgpu::PresentMode::Fifo];
        assert_eq!(
            SceneRenderer::select_present_mode(Some(wgpu::PresentMode::Immediate), &fifo_only),
            wgpu::PresentMode::Fifo
        );
        assert_eq!(
            SceneRenderer::select_present_mode(None, &fifo_only),
            wgpu::PresentMode::Fifo
        );

        let all_modes = [
            wgpu::PresentMode::Fifo,
            wgpu::PresentMode::Mailbox,
            wgpu::PresentMode::Immediate,
        ];
        assert_eq!(
            SceneRenderer::select_present_mode(Some(wgpu::PresentMode::Immediate), &all_modes),
            wgpu::PresentMode::Immediate
        );
        assert_eq!(
            SceneRenderer::select_present_mode(Some(wgpu::PresentMode::Mailbox), &all_modes),
            wgpu::PresentMode::Mailbox
        );
        assert_eq!(
            SceneRenderer::select_present_mode(None, &all_modes),
            wgpu::PresentMode::Mailbox
        );
    }

    #[test]
    fn ui_overlay_skips_redundant_uploads_when_pixels_are_unchanged() {
        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([32, 32]))
            .expect("native offscreen renderer");
        let frame_a = vec![128u8; 4 * 4 * 4];
        let mut frame_b = frame_a.clone();
        frame_b[0] = 255;

        assert_eq!(renderer.ui_overlay_uploads(), 0);
        renderer
            .set_ui_overlay(4, 4, &frame_a)
            .expect("first upload");
        assert_eq!(renderer.ui_overlay_uploads(), 1);

        // Identical pixels and dimensions skip GPU upload.
        renderer
            .set_ui_overlay(4, 4, &frame_a)
            .expect("unchanged upload skipped");
        assert_eq!(renderer.ui_overlay_uploads(), 1);

        // Any changed byte triggers a fresh upload.
        renderer
            .set_ui_overlay(4, 4, &frame_b)
            .expect("changed upload");
        assert_eq!(renderer.ui_overlay_uploads(), 2);

        // Repeating the changed frame skips again.
        renderer
            .set_ui_overlay(4, 4, &frame_b)
            .expect("unchanged changed-frame skipped");
        assert_eq!(renderer.ui_overlay_uploads(), 2);

        // Clearing invalidates the cached signature so re-uploading uploads again.
        renderer.clear_ui_overlay();
        renderer
            .set_ui_overlay(4, 4, &frame_b)
            .expect("upload after clear");
        assert_eq!(renderer.ui_overlay_uploads(), 3);

        // Partial region upload also invalidates the cached full-frame signature.
        renderer
            .set_ui_overlay_region([0, 0], [1, 1], &[1, 2, 3, 255])
            .expect("region upload");
        assert_eq!(renderer.ui_overlay_uploads(), 4);
        renderer
            .set_ui_overlay(4, 4, &frame_b)
            .expect("upload after region");
        assert_eq!(renderer.ui_overlay_uploads(), 5);
    }

    #[test]
    fn frame_stats_camera_revision_and_sprite_batch_admission() {
        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
            .expect("native offscreen renderer");

        // Camera revision starts at 0, stays unchanged on identical set_camera, bumps on change.
        let rev0 = renderer.camera_revision();
        let initial_camera = renderer.camera_json();
        renderer.set_camera(&initial_camera).expect("same camera");
        assert_eq!(renderer.camera_revision(), rev0);
        renderer.set_camera_2d(5.0, -3.0, 12.0).expect("move 2d");
        let rev1 = renderer.camera_revision();
        assert!(rev1 > rev0);
        renderer.set_camera_2d(5.0, -3.0, 12.0).expect("same 2d");
        assert_eq!(renderer.camera_revision(), rev1);

        // Frame stats track UI upload mode & bytes without JSON serialization.
        let stats0 = renderer.frame_stats();
        assert_eq!(stats0.ui_upload_mode, UiUploadMode::None);
        assert_eq!(stats0.ui_upload_bytes, 0);
        assert!(!stats0.backend.is_empty());

        let pixels = vec![255u8; 8 * 8 * 4];
        renderer.set_ui_overlay(8, 8, &pixels).expect("full upload");
        let stats1 = renderer.frame_stats();
        assert_eq!(stats1.ui_upload_mode, UiUploadMode::Full);
        assert_eq!(stats1.ui_upload_bytes, 8 * 8 * 4);

        renderer
            .set_ui_overlay(8, 8, &pixels)
            .expect("unchanged skipped");
        let stats2 = renderer.frame_stats();
        assert_eq!(stats2.ui_upload_mode, UiUploadMode::Skipped);
        assert_eq!(stats2.ui_upload_bytes, 0);

        renderer
            .set_ui_overlay_region([0, 0], [2, 2], &[1u8; 2 * 2 * 4])
            .expect("partial region");
        let stats3 = renderer.frame_stats();
        assert_eq!(stats3.ui_upload_mode, UiUploadMode::Partial);
        assert_eq!(stats3.ui_upload_bytes, 2 * 2 * 4);

        // Staged sprite batch textures appear in render_asset_ids, missing_textures, and has_missing_resources.
        let tex_id = "e".repeat(64);
        let shared = std::sync::Arc::new(engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: tex_id.clone(),
                filter: "linear".into(),
                layer: 0,
                blend: engine_model::SpriteBlend::Alpha,
                instances: vec![engine_model::SpriteInstance2d::default()],
            }],
        });
        renderer
            .set_sprite_batches_shared(std::sync::Arc::clone(&shared))
            .expect("stage batches");
        // Re-staging the same Arc hits the ptr_eq fast path.
        renderer
            .set_sprite_batches_shared(shared)
            .expect("stage same arc");
        let missing: Vec<String> =
            serde_json::from_str(&renderer.missing_textures(&[], Vec::new())).unwrap();
        assert!(missing.contains(&tex_id));
        assert!(renderer.has_missing_resources(&[]));
        let refs: serde_json::Value =
            serde_json::from_str(&renderer.render_asset_ids(&[], Vec::new())).unwrap();
        assert!(
            refs["textures"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(tex_id.as_str()))
        );
    }

    #[test]
    fn sprite_batches_end_to_end_rendering_blend_hdr_flip_rotation_and_buffer_reuse() {
        use sha2::{Digest, Sha256};
        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
            .expect("native offscreen renderer");
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer.set_camera_2d(0.0, 0.0, 4.0).expect("2d camera");

        // 2x2 asymmetric RGBA texture: TL=Red, TR=Green, BL=Blue, BR=White.
        let quad_png = CapturedFrame {
            width: 2,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, // top row: Red, Green
                0, 0, 255, 255, 255, 255, 255, 255, // bottom row: Blue, White
            ],
        }
        .png_bytes()
        .expect("quad png");
        let quad_tex = format!("{:x}", Sha256::digest(&quad_png));
        renderer
            .import_texture(&quad_tex, &quad_png)
            .expect("import quad texture");

        let white_png = CapturedFrame {
            width: 2,
            height: 2,
            rgba: vec![255; 2 * 2 * 4],
        }
        .png_bytes()
        .expect("white png");
        let white_tex = format!("{:x}", Sha256::digest(&white_png));
        renderer
            .import_texture(&white_tex, &white_png)
            .expect("import white texture");

        let pixel = |frame: &CapturedFrame, x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * frame.width + x) * 4) as usize;
            [
                frame.rgba[idx],
                frame.rgba[idx + 1],
                frame.rgba[idx + 2],
                frame.rgba[idx + 3],
            ]
        };
        let draw_single =
            |renderer: &mut SceneRenderer, inst: engine_model::SpriteInstance2d| -> CapturedFrame {
                renderer
                    .set_sprite_batches_shared(std::sync::Arc::new(engine_model::SpriteBatches2d {
                        batches: vec![engine_model::SpriteBatch2d {
                            texture: quad_tex.clone(),
                            filter: "nearest".into(),
                            layer: 0,
                            blend: engine_model::SpriteBlend::Alpha,
                            instances: vec![inst],
                        }],
                    }))
                    .expect("stage single batch");
                renderer
                    .draw_entities_with_trails(&[], &[], &[])
                    .expect("draw single batch");
                renderer.capture_rgba().expect("capture")
            };

        // 1) Unflipped 2x2 world-unit quad centered at (0, 0) covers pixels [32..96, 32..96].
        let base_inst = engine_model::SpriteInstance2d {
            id: 1,
            position: [0.0, 0.0, 0.0],
            size: [2.0, 2.0],
            anchor: [0.5, 0.5],
            ..Default::default()
        };
        let normal = draw_single(&mut renderer, base_inst);
        let tl = pixel(&normal, 48, 48);
        let tr = pixel(&normal, 80, 48);
        let bl = pixel(&normal, 48, 80);
        let br = pixel(&normal, 80, 80);
        assert!(tl[0] > 180 && tl[1] < 60 && tl[2] < 60, "TL red: {tl:?}");
        assert!(tr[1] > 180 && tr[0] < 60 && tr[2] < 60, "TR green: {tr:?}");
        assert!(bl[2] > 180 && bl[0] < 60 && bl[1] < 60, "BL blue: {bl:?}");
        assert!(
            br[0] > 180 && br[1] > 180 && br[2] > 180,
            "BR white: {br:?}"
        );

        // 2) flip_x swaps left and right quadrants.
        let flipped_x = draw_single(
            &mut renderer,
            engine_model::SpriteInstance2d {
                flip_x: true,
                ..base_inst
            },
        );
        let fx_tl = pixel(&flipped_x, 48, 48);
        let fx_tr = pixel(&flipped_x, 80, 48);
        assert!(
            fx_tl[1] > 180 && fx_tl[0] < 60,
            "flip_x TL green: {fx_tl:?}"
        );
        assert!(fx_tr[0] > 180 && fx_tr[1] < 60, "flip_x TR red: {fx_tr:?}");

        // 3) flip_y swaps top and bottom quadrants.
        let flipped_y = draw_single(
            &mut renderer,
            engine_model::SpriteInstance2d {
                flip_y: true,
                ..base_inst
            },
        );
        let fy_tl = pixel(&flipped_y, 48, 48);
        let fy_bl = pixel(&flipped_y, 48, 80);
        assert!(fy_tl[2] > 180 && fy_tl[0] < 60, "flip_y TL blue: {fy_tl:?}");
        assert!(fy_bl[0] > 180 && fy_bl[2] < 60, "flip_y BL red: {fy_bl:?}");

        // 4) 90-degree CCW rotation moves TR (Green) -> TL and TL (Red) -> BL.
        let rotated = draw_single(
            &mut renderer,
            engine_model::SpriteInstance2d {
                rotation: std::f32::consts::FRAC_PI_2,
                ..base_inst
            },
        );
        let rot_tl = pixel(&rotated, 48, 48);
        let rot_bl = pixel(&rotated, 48, 80);
        assert!(
            rot_tl[1] > 180 && rot_tl[0] < 60,
            "rot90 TL green: {rot_tl:?}"
        );
        assert!(
            rot_bl[0] > 180 && rot_bl[1] < 60,
            "rot90 BL red: {rot_bl:?}"
        );

        // 5) Additive blend + HDR tint (> 1.0) accumulates brighter than a single low-intensity sprite.
        let additive_one = engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: white_tex.clone(),
                filter: "nearest".into(),
                layer: 0,
                blend: engine_model::SpriteBlend::Additive,
                instances: vec![engine_model::SpriteInstance2d {
                    id: 1,
                    position: [0.0, 0.0, 0.0],
                    size: [2.0, 2.0],
                    anchor: [0.5, 0.5],
                    tint: [0.25, 0.25, 0.05, 1.0],
                    ..Default::default()
                }],
            }],
        };
        renderer
            .set_sprite_batches_shared(std::sync::Arc::new(additive_one))
            .expect("stage single additive");
        renderer
            .draw_entities_with_trails(&[], &[], &[])
            .expect("draw single additive");
        let single_center = pixel(&renderer.capture_rgba().expect("capture"), 64, 64);

        let additive_hdr = engine_model::SpriteBatches2d {
            batches: vec![engine_model::SpriteBatch2d {
                texture: white_tex.clone(),
                filter: "nearest".into(),
                layer: 0,
                blend: engine_model::SpriteBlend::Additive,
                instances: vec![
                    engine_model::SpriteInstance2d {
                        id: 1,
                        position: [0.0, 0.0, 0.0],
                        size: [2.0, 2.0],
                        anchor: [0.5, 0.5],
                        tint: [1.8, 0.1, 0.05, 1.0],
                        ..Default::default()
                    },
                    engine_model::SpriteInstance2d {
                        id: 2,
                        position: [0.0, 0.0, 0.0],
                        size: [2.0, 2.0],
                        anchor: [0.5, 0.5],
                        tint: [0.1, 1.8, 0.05, 1.0],
                        ..Default::default()
                    },
                ],
            }],
        };
        renderer
            .set_sprite_batches_shared(std::sync::Arc::new(additive_hdr))
            .expect("stage additive hdr");
        renderer
            .draw_entities_with_trails(&[], &[], &[])
            .expect("draw additive hdr");
        let hdr_center = pixel(&renderer.capture_rgba().expect("capture"), 64, 64);
        assert!(
            hdr_center[0] > single_center[0].saturating_add(40)
                && hdr_center[1] > single_center[1].saturating_add(40),
            "expected additive HDR brighter than single: single={single_center:?} hdr={hdr_center:?}"
        );

        // 6) Large >2MiB sprite upload (14,000 sprites) grows GPU buffer geometrically, reuses it
        // across count fluctuations, and avoids cpu_staging trims via chunked uploads.
        let make_many = |count: u32| {
            std::sync::Arc::new(engine_model::SpriteBatches2d {
                batches: vec![engine_model::SpriteBatch2d {
                    texture: white_tex.clone(),
                    filter: "nearest".into(),
                    layer: 0,
                    blend: engine_model::SpriteBlend::Alpha,
                    instances: (0..count)
                        .map(|i| engine_model::SpriteInstance2d {
                            id: i + 1,
                            position: [
                                ((i % 100) as f32) * 0.02 - 1.0,
                                ((i / 100) as f32) * 0.01 - 0.7,
                                0.0,
                            ],
                            size: [0.02, 0.02],
                            ..Default::default()
                        })
                        .collect(),
                }],
            })
        };
        let batch_14k = make_many(14_000);
        renderer
            .set_sprite_batches_shared(std::sync::Arc::clone(&batch_14k))
            .expect("stage 14k");
        renderer
            .draw_entities_with_trails(&[], &[], &[])
            .expect("draw 14k #1");
        renderer
            .draw_entities_with_trails(&[], &[], &[])
            .expect("draw 14k #2");
        let stats_14k = renderer.frame_stats();
        assert_eq!(stats_14k.sprite_quads, 14_000);
        assert_eq!(stats_14k.sprite_batches, 1);
        let caps_14k: serde_json::Value =
            serde_json::from_str(&renderer.capabilities_json()).expect("caps 14k");
        let expected_min_bytes = 16_384 * std::mem::size_of::<sprites::Instance>();
        let buf_bytes_14k = caps_14k["sprites"]["instance_buffer_bytes"]
            .as_u64()
            .unwrap() as usize;
        assert!(
            buf_bytes_14k >= expected_min_bytes,
            "expected power-of-two GPU buffer >= {expected_min_bytes}, got {buf_bytes_14k}"
        );
        assert_eq!(
            caps_14k["cpu_staging"]["trims"],
            serde_json::json!([0, 0, 0])
        );

        // Fluctuating down to 10,000 sprites retains the same GPU buffer without shrinking.
        renderer
            .set_sprite_batches_shared(make_many(10_000))
            .expect("stage 10k");
        renderer
            .draw_entities_with_trails(&[], &[], &[])
            .expect("draw 10k");
        let caps_10k: serde_json::Value =
            serde_json::from_str(&renderer.capabilities_json()).expect("caps 10k");
        assert_eq!(
            caps_10k["sprites"]["instance_buffer_bytes"],
            caps_14k["sprites"]["instance_buffer_bytes"]
        );
        assert_eq!(
            caps_10k["cpu_staging"]["trims"],
            serde_json::json!([0, 0, 0])
        );
        // Non-2D-lit draws never re-upload the 20.5 KiB default lighting2d uniform buffer.
        assert_eq!(renderer.lighting2d_uploads, 0);

        // 7) Pooled Arc<SpriteBatches2d> interpolation reuses instance storage across alpha draws.
        let prev_arc = make_many(256);
        let curr_arc = make_many(256);
        renderer
            .set_interpolated_sprite_batches_shared(
                std::sync::Arc::clone(&prev_arc),
                std::sync::Arc::clone(&curr_arc),
                0.25,
            )
            .expect("interp 0.25");
        let pooled_ptr = renderer.sprite_batches().batches[0].instances.as_ptr();
        renderer
            .set_interpolated_sprite_batches_shared(prev_arc, curr_arc, 0.75)
            .expect("interp 0.75");
        assert_eq!(
            renderer.sprite_batches().batches[0].instances.as_ptr(),
            pooled_ptr
        );
    }

    #[cfg(feature = "native")]
    #[test]
    fn active_lighting2d_uniform_cache_skips_unchanged_uploads() {
        let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
            .expect("native offscreen renderer");
        assert_eq!(renderer.lighting2d_uploads, 0);

        let mut lamp: RenderEntity = serde_json::from_value(serde_json::json!({
            "id": "lamp-1",
            "label": "Lamp",
            "kind": "none",
            "translation": [0, 0, 0],
            "rotation": [0, 0, 0, 1],
            "scale": [1, 1, 1],
            "color": [1, 1, 1],
            "role": "object",
            "active": true
        }))
        .unwrap();
        lamp.light2d = Some(Box::new(engine_model::Light2dDefinition {
            color: [1.0, 0.8, 0.6],
            intensity: 2.0,
            radius: 4.0,
            ..Default::default()
        }));
        let entities = [lamp];

        // First active 2D-lit frame uploads once.
        renderer
            .draw_entities_with_trails(&entities, &[], &[])
            .expect("first lit frame");
        assert_eq!(renderer.lighting2d_uploads, 1);

        // Identical second active 2D-lit frame skips upload.
        renderer
            .draw_entities_with_trails(&entities, &[], &[])
            .expect("second identical lit frame");
        assert_eq!(renderer.lighting2d_uploads, 1);

        // Mutating light state triggers a fresh upload.
        let mut moved = entities.clone();
        moved[0].translation = [1.5, 0.0, 0.0];
        renderer
            .draw_entities_with_trails(&moved, &[], &[])
            .expect("moved lit frame");
        assert_eq!(renderer.lighting2d_uploads, 2);

        // Returning to inactive resets buffer to default once, then stays cached.
        renderer
            .draw_entities_with_trails(&[], &[], &[])
            .expect("reset to unlit");
        assert_eq!(renderer.lighting2d_uploads, 3);
        renderer
            .draw_entities_with_trails(&[], &[], &[])
            .expect("second unlit");
        assert_eq!(renderer.lighting2d_uploads, 3);
    }

    #[test]
    fn instance_with_model_affine_cofactor_matches_full_inverse_transpose() {
        let shear = Mat4::from_cols_array(&[
            1.5, 0.3, -0.2, 0.0, //
            -0.4, 2.0, 0.5, 0.0, //
            0.1, -0.6, 0.75, 0.0, //
            4.0, -7.0, 2.5, 1.0,
        ]);
        let cases = [
            Mat4::IDENTITY,
            Mat4::from_scale_rotation_translation(
                Vec3::new(2.0, 0.5, 3.0),
                glam::Quat::from_euler(glam::EulerRot::YXZ, 0.7, -0.4, 1.1),
                Vec3::new(-5.0, 3.0, 12.0),
            ),
            Mat4::from_scale_rotation_translation(
                Vec3::new(-1.5, 2.5, 0.8),
                glam::Quat::from_rotation_x(0.9),
                Vec3::new(1.0, -2.0, 4.0),
            ),
            shear,
        ];
        for model in cases {
            let instance = Instance::with_model(model, [0.4, 0.5, 0.6], 0.3, 0.8);
            let expected_n = model.inverse().transpose().to_cols_array_2d();
            for (col, (got_col, exp_col)) in
                instance.normal.iter().zip(&expected_n[..3]).enumerate()
            {
                for (row, (&got, &exp)) in got_col[..3].iter().zip(&exp_col[..3]).enumerate() {
                    assert!(
                        (got - exp).abs() < 1e-5,
                        "mismatch at [{col}][{row}]: got {got} expected {exp}",
                    );
                }
                assert_eq!(got_col[3], 0.0);
            }
            let expected_neg = if model.determinant() < 0. { 2. } else { 0. };
            assert_eq!(instance.material[3], expected_neg);
        }
    }
}
