//! Tiled Forward+ compute light culling subsystem (desktop compute-capable adapters).
//!
//! Lifts dynamic local lights (point, spot, rect) from the WebGL2-safe 16-light UBO limit
//! up to 256 active lights via a 16x16 screen-space tile compute culling pass (`light_cull.wgsl`).
//! Gracefully reports `supported: false` on adapters lacking compute shaders (e.g. WebGL2).

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3, Vec4};

/// Screen-space tile width/height in pixels.
pub const TILE_SIZE: u32 = 16;

/// Maximum simultaneous active local lights in Tiled Forward+ mode.
pub const MAX_TILED_LIGHTS: usize = 256;

/// Maximum local lights recorded per 16x16 screen tile.
pub const MAX_LIGHTS_PER_TILE: usize = 32;

/// Flat stride in `u32` elements per tile in `tile_light_lists`: `[count, idx_0 .. idx_31]`.
pub const TILE_LIGHT_LIST_STRIDE: usize = 1 + MAX_LIGHTS_PER_TILE;

/// Compute workgroup edge length (8x8 = 64 tiles per workgroup, 1 thread per tile)
/// for the frustum-only fallback path.
pub const CULL_WORKGROUP_SIZE: u32 = 8;

/// Compute workgroup edge length (16x16 = 256 threads per tile, 1 thread per pixel)
/// for the depth-bounded 2.5D Forward+ culling path.
pub const CULL_25D_WORKGROUP_SIZE: u32 = 16;

/// WGSL source for the tile light culling compute shader.
pub const LIGHT_CULL_WGSL: &str = include_str!("light_cull.wgsl");

/// GPU-layout local light struct matching `_engine_LocalLight` in `arena.wgsl` and
/// `LocalLight` in `light_cull.wgsl` (96 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct LocalLightUniform {
    pub position_range: [f32; 4],
    pub color_intensity: [f32; 4],
    pub direction_outer: [f32; 4],
    pub inner_kind: [f32; 4],
    pub area_x: [f32; 4],
    pub area_y: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<LocalLightUniform>() == 96);

/// Adapter capability detection for Tiled Forward+ compute light culling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TiledLightingCapabilities {
    pub supported: bool,
}

impl TiledLightingCapabilities {
    /// Detect whether `backend`, `downlevel`, and requested device `limits` can execute
    /// `light_cull.wgsl` and read-only fragment storage light buffers.
    pub fn detect(
        backend: wgpu::Backend,
        downlevel: &wgpu::DownlevelCapabilities,
        limits: &wgpu::Limits,
    ) -> Self {
        let min_light_bytes = (MAX_TILED_LIGHTS * std::mem::size_of::<LocalLightUniform>()) as u64;
        let supported = backend != wgpu::Backend::Gl
            && downlevel
                .flags
                .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
            && limits.max_storage_buffers_per_shader_stage >= 2
            && limits.max_compute_invocations_per_workgroup
                >= CULL_WORKGROUP_SIZE * CULL_WORKGROUP_SIZE
            && limits.max_compute_workgroup_size_x >= CULL_WORKGROUP_SIZE
            && limits.max_compute_workgroup_size_y >= CULL_WORKGROUP_SIZE
            && limits.max_compute_workgroups_per_dimension >= 256
            && limits.max_storage_buffer_binding_size >= min_light_bytes;
        Self { supported }
    }
}

/// Telemetry snapshot for Tiled Forward+ light culling (also serialized into `capabilities_json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct TiledLightingStats {
    pub supported: bool,
    pub enabled: bool,
    pub max_lights: u32,
    pub active_lights: u32,
    pub tile_size: u32,
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub max_lights_per_tile: u32,
    pub dispatches: u64,
    pub depth_25d_supported: bool,
    pub depth_25d_dispatches: u64,
}

impl TiledLightingStats {
    pub fn disabled(supported: bool) -> Self {
        Self {
            supported,
            enabled: false,
            max_lights: MAX_TILED_LIGHTS as u32,
            active_lights: 0,
            tile_size: TILE_SIZE,
            tiles_x: 0,
            tiles_y: 0,
            max_lights_per_tile: MAX_LIGHTS_PER_TILE as u32,
            dispatches: 0,
            depth_25d_supported: false,
            depth_25d_dispatches: 0,
        }
    }
}

/// Compute `(tiles_x, tiles_y)` covering a `[width, height]` viewport with `TILE_SIZE` tiles.
#[inline]
pub fn tile_grid_dims(viewport: [u32; 2]) -> (u32, u32) {
    let w = viewport[0].max(1);
    let h = viewport[1].max(1);
    (w.div_ceil(TILE_SIZE), h.div_ceil(TILE_SIZE))
}

/// Uniform payload consumed by `light_cull.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct LightCullParams {
    pub view: [[f32; 4]; 4],
    pub inv_projection: [[f32; 4]; 4],
    pub viewport_tiles: [u32; 4],
    pub light_info: [u32; 4],
}

const _: () = assert!(std::mem::size_of::<LightCullParams>() == 160);

/// Uniform payload consumed by the tiled Forward+ fragment shader (`@group(1) @binding(3)`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct TiledFragmentParams {
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub light_count: u32,
    pub tile_size: u32,
}

const _: () = assert!(std::mem::size_of::<TiledFragmentParams>() == 16);

#[inline]
fn unproject_view(inv_proj: Mat4, ndc: Vec3) -> Vec3 {
    let p = inv_proj * ndc.extend(1.0);
    p.truncate() / p.w
}

#[inline]
fn make_plane(p0: Vec3, e1: Vec3, e2: Vec3) -> Vec4 {
    let n = e1.cross(e2);
    let len_sq = n.length_squared();
    let unit = if len_sq > 1e-20 {
        n / len_sq.sqrt()
    } else {
        Vec3::ZERO
    };
    unit.extend(-unit.dot(p0))
}

/// Deterministic CPU reference implementation of `light_cull.wgsl`.
///
/// Returns a flat `Vec<u32>` of length `tiles_x * tiles_y * TILE_LIGHT_LIST_STRIDE`,
/// where tile `(tx, ty)` occupies `base = (ty * tiles_x + tx) * TILE_LIGHT_LIST_STRIDE`:
/// `out[base]` is the culled light count (`<= MAX_LIGHTS_PER_TILE`), and
/// `out[base + 1 .. base + 1 + count]` holds ascending light indices into `lights`.
pub fn cull_lights_cpu_reference(
    view: Mat4,
    inv_projection: Mat4,
    viewport: [u32; 2],
    lights: &[LocalLightUniform],
) -> Vec<u32> {
    let (tiles_x, tiles_y) = tile_grid_dims(viewport);
    let total_tiles = (tiles_x as usize) * (tiles_y as usize);
    let mut out = vec![0u32; total_tiles * TILE_LIGHT_LIST_STRIDE];
    let vp_w = viewport[0].max(1) as f32;
    let vp_h = viewport[1].max(1) as f32;
    let light_count = lights.len().min(MAX_TILED_LIGHTS);

    for ty in 0..tiles_y {
        for tx in 0..tiles_x {
            let px0 = (tx * TILE_SIZE) as f32;
            let py0 = (ty * TILE_SIZE) as f32;
            let px1 = ((tx + 1) * TILE_SIZE).min(viewport[0].max(1)) as f32;
            let py1 = ((ty + 1) * TILE_SIZE).min(viewport[1].max(1)) as f32;

            let ndc_x0 = (px0 / vp_w) * 2.0 - 1.0;
            let ndc_x1 = (px1 / vp_w) * 2.0 - 1.0;
            let ndc_y_top = 1.0 - (py0 / vp_h) * 2.0;
            let ndc_y_bot = 1.0 - (py1 / vp_h) * 2.0;

            let ntl = unproject_view(inv_projection, Vec3::new(ndc_x0, ndc_y_top, 0.0));
            let ntr = unproject_view(inv_projection, Vec3::new(ndc_x1, ndc_y_top, 0.0));
            let nbl = unproject_view(inv_projection, Vec3::new(ndc_x0, ndc_y_bot, 0.0));
            let nbr = unproject_view(inv_projection, Vec3::new(ndc_x1, ndc_y_bot, 0.0));
            let ftl = unproject_view(inv_projection, Vec3::new(ndc_x0, ndc_y_top, 1.0));
            let ftr = unproject_view(inv_projection, Vec3::new(ndc_x1, ndc_y_top, 1.0));
            let fbl = unproject_view(inv_projection, Vec3::new(ndc_x0, ndc_y_bot, 1.0));
            let fbr = unproject_view(inv_projection, Vec3::new(ndc_x1, ndc_y_bot, 1.0));

            let p_left = make_plane(nbl, fbl - nbl, ftl - fbl);
            let p_right = make_plane(nbr, ftr - fbr, fbr - nbr);
            let p_top = make_plane(ntl, ftl - ntl, ftr - ftl);
            let p_bottom = make_plane(nbl, fbr - fbl, fbl - nbl);
            let near_z = ntl.z.max(ntr.z).max(nbl.z.max(nbr.z));
            let far_z = ftl.z.min(ftr.z).min(fbl.z.min(fbr.z));
            let p_near = Vec4::new(0.0, 0.0, -1.0, near_z);
            let p_far = Vec4::new(0.0, 0.0, 1.0, -far_z);

            let tile_index = (ty as usize) * (tiles_x as usize) + (tx as usize);
            let base = tile_index * TILE_LIGHT_LIST_STRIDE;
            let mut count = 0usize;

            for (i, light) in lights.iter().take(light_count).enumerate() {
                let mut radius = light.position_range[3];
                if light.inner_kind[1] > 1.5 {
                    let ax = Vec3::from_slice(&light.area_x[..3]);
                    let ay = Vec3::from_slice(&light.area_y[..3]);
                    radius += ax.length() + ay.length();
                }
                if radius <= 0.0 {
                    continue;
                }
                let center_world = Vec3::from_slice(&light.position_range[..3]);
                let center_view = (view * center_world.extend(1.0)).truncate();
                let neg_r = -radius;
                if p_near.truncate().dot(center_view) + p_near.w < neg_r {
                    continue;
                }
                if p_far.truncate().dot(center_view) + p_far.w < neg_r {
                    continue;
                }
                if p_left.truncate().dot(center_view) + p_left.w < neg_r {
                    continue;
                }
                if p_right.truncate().dot(center_view) + p_right.w < neg_r {
                    continue;
                }
                if p_top.truncate().dot(center_view) + p_top.w < neg_r {
                    continue;
                }
                if p_bottom.truncate().dot(center_view) + p_bottom.w < neg_r {
                    continue;
                }
                if count < MAX_LIGHTS_PER_TILE {
                    out[base + 1 + count] = i as u32;
                    count += 1;
                }
            }
            out[base] = count as u32;
        }
    }
    out
}

/// Deterministic CPU reference implementation of 2.5D depth-bounded `main_depth_25d`
/// in `light_cull.wgsl`.
///
/// `depth_buffer` contains `viewport[0] * viewport[1]` NDC depth values in `[0.0, 1.0]`
/// (`>= 0.999999` represents unoccupied sky/clear pixels). Each 16x16 tile computes
/// `[tile_min_z, tile_max_z]` in positive view distance and a 32-bit `tile_depth_mask`
/// across that range, pruning lights in empty depth gaps between foreground and background
/// geometry while preserving deterministic ascending light index ordering.
pub fn cull_lights_25d_cpu_reference(
    view: Mat4,
    inv_projection: Mat4,
    viewport: [u32; 2],
    depth_buffer: &[f32],
    lights: &[LocalLightUniform],
) -> Vec<u32> {
    let vp_w_u = viewport[0].max(1);
    let vp_h_u = viewport[1].max(1);
    let (tiles_x, tiles_y) = tile_grid_dims(viewport);
    let total_tiles = (tiles_x as usize) * (tiles_y as usize);
    let mut out = vec![0u32; total_tiles * TILE_LIGHT_LIST_STRIDE];
    let vp_w = vp_w_u as f32;
    let vp_h = vp_h_u as f32;
    let light_count = lights.len().min(MAX_TILED_LIGHTS);

    for ty in 0..tiles_y {
        for tx in 0..tiles_x {
            let mut min_z = f32::MAX;
            let mut max_z = 0.0_f32;
            let mut sample_z = [0.0_f32; (TILE_SIZE * TILE_SIZE) as usize];
            let mut sample_valid = [false; (TILE_SIZE * TILE_SIZE) as usize];

            for ly in 0..TILE_SIZE {
                let py = ty * TILE_SIZE + ly;
                if py >= vp_h_u {
                    continue;
                }
                for lx in 0..TILE_SIZE {
                    let px = tx * TILE_SIZE + lx;
                    if px >= vp_w_u {
                        continue;
                    }
                    let d = depth_buffer[(py * vp_w_u + px) as usize];
                    if d < 0.999999 {
                        let ndc_x = ((px as f32 + 0.5) / vp_w) * 2.0 - 1.0;
                        let ndc_y = 1.0 - ((py as f32 + 0.5) / vp_h) * 2.0;
                        let p = inv_projection * Vec4::new(ndc_x, ndc_y, d, 1.0);
                        let view_z = p.z / if p.w.abs() < 1e-6 { 1.0 } else { p.w };
                        let z_pos = (-view_z).max(0.0);
                        let idx = (ly * TILE_SIZE + lx) as usize;
                        sample_valid[idx] = true;
                        sample_z[idx] = z_pos;
                        min_z = min_z.min(z_pos);
                        max_z = max_z.max(z_pos);
                    }
                }
            }

            let tile_index = (ty as usize) * (tiles_x as usize) + (tx as usize);
            let base = tile_index * TILE_LIGHT_LIST_STRIDE;
            if min_z == f32::MAX || max_z < min_z {
                out[base] = 0;
                continue;
            }
            let z_span = (max_z - min_z).max(0.0);
            let mut depth_mask = 0u32;
            for idx in 0..sample_valid.len() {
                if sample_valid[idx] {
                    let bit = if z_span <= 1e-5 {
                        0u32
                    } else {
                        (((sample_z[idx] - min_z) / z_span).clamp(0.0, 1.0) * 32.0)
                            .floor()
                            .min(31.0) as u32
                    };
                    depth_mask |= 1u32 << bit;
                }
            }
            if depth_mask == 0 {
                out[base] = 0;
                continue;
            }

            let px0 = (tx * TILE_SIZE) as f32;
            let py0 = (ty * TILE_SIZE) as f32;
            let px1 = ((tx + 1) * TILE_SIZE).min(vp_w_u) as f32;
            let py1 = ((ty + 1) * TILE_SIZE).min(vp_h_u) as f32;

            let ndc_x0 = (px0 / vp_w) * 2.0 - 1.0;
            let ndc_x1 = (px1 / vp_w) * 2.0 - 1.0;
            let ndc_y_top = 1.0 - (py0 / vp_h) * 2.0;
            let ndc_y_bot = 1.0 - (py1 / vp_h) * 2.0;

            let ntl = unproject_view(inv_projection, Vec3::new(ndc_x0, ndc_y_top, 0.0));
            let ntr = unproject_view(inv_projection, Vec3::new(ndc_x1, ndc_y_top, 0.0));
            let nbl = unproject_view(inv_projection, Vec3::new(ndc_x0, ndc_y_bot, 0.0));
            let nbr = unproject_view(inv_projection, Vec3::new(ndc_x1, ndc_y_bot, 0.0));
            let ftl = unproject_view(inv_projection, Vec3::new(ndc_x0, ndc_y_top, 1.0));
            let ftr = unproject_view(inv_projection, Vec3::new(ndc_x1, ndc_y_top, 1.0));
            let fbl = unproject_view(inv_projection, Vec3::new(ndc_x0, ndc_y_bot, 1.0));
            let fbr = unproject_view(inv_projection, Vec3::new(ndc_x1, ndc_y_bot, 1.0));

            let p_left = make_plane(nbl, fbl - nbl, ftl - fbl);
            let p_right = make_plane(nbr, ftr - fbr, fbr - nbr);
            let p_top = make_plane(ntl, ftl - ntl, ftr - ftl);
            let p_bottom = make_plane(nbl, fbr - fbl, fbl - nbl);
            let near_z = ntl.z.max(ntr.z).max(nbl.z.max(nbr.z));
            let far_z = ftl.z.min(ftr.z).min(fbl.z.min(fbr.z));
            let p_near = Vec4::new(0.0, 0.0, -1.0, near_z);
            let p_far = Vec4::new(0.0, 0.0, 1.0, -far_z);

            let eps = (z_span * 1e-4).max(1e-3);
            let mut count = 0usize;

            for (i, light) in lights.iter().take(light_count).enumerate() {
                let mut radius = light.position_range[3];
                if light.inner_kind[1] > 1.5 {
                    let ax = Vec3::from_slice(&light.area_x[..3]);
                    let ay = Vec3::from_slice(&light.area_y[..3]);
                    radius += ax.length() + ay.length();
                }
                if radius <= 0.0 {
                    continue;
                }
                let center_world = Vec3::from_slice(&light.position_range[..3]);
                let center_view = (view * center_world.extend(1.0)).truncate();
                let light_z_pos = -center_view.z;
                let light_min_z = light_z_pos - radius - eps;
                let light_max_z = light_z_pos + radius + eps;
                if light_max_z < min_z || light_min_z > max_z {
                    continue;
                }
                let light_mask = if z_span > 1e-5 {
                    let b0 = (((light_min_z - min_z) / z_span).clamp(0.0, 1.0) * 32.0)
                        .floor()
                        .min(31.0) as u32;
                    let b1 = (((light_max_z - min_z) / z_span).clamp(0.0, 1.0) * 32.0)
                        .floor()
                        .min(31.0) as u32;
                    let width = b1 - b0 + 1;
                    let bits = if width >= 32 {
                        u32::MAX
                    } else {
                        (1u32 << width) - 1
                    };
                    bits << b0
                } else {
                    1u32
                };
                if (depth_mask & light_mask) == 0 {
                    continue;
                }
                let neg_r = -radius;
                if p_near.truncate().dot(center_view) + p_near.w < neg_r {
                    continue;
                }
                if p_far.truncate().dot(center_view) + p_far.w < neg_r {
                    continue;
                }
                if p_left.truncate().dot(center_view) + p_left.w < neg_r {
                    continue;
                }
                if p_right.truncate().dot(center_view) + p_right.w < neg_r {
                    continue;
                }
                if p_top.truncate().dot(center_view) + p_top.w < neg_r {
                    continue;
                }
                if p_bottom.truncate().dot(center_view) + p_bottom.w < neg_r {
                    continue;
                }
                if count < MAX_LIGHTS_PER_TILE {
                    out[base + 1 + count] = i as u32;
                    count += 1;
                }
            }
            out[base] = count as u32;
        }
    }
    out
}

/// Depth-bounded 2.5D pipelines (1x and 4x MSAA hardware depth).
struct Depth25dPipelines {
    layout_1x: wgpu::BindGroupLayout,
    pipeline_1x: wgpu::ComputePipeline,
    layout_msaa: wgpu::BindGroupLayout,
    pipeline_msaa: wgpu::ComputePipeline,
}

/// GPU resource owner for Tiled Forward+ compute light culling.
pub struct TiledLightCuller {
    pub enabled: bool,
    compute_pipeline: wgpu::ComputePipeline,
    compute_bind_group_layout: wgpu::BindGroupLayout,
    compute_bind_group: wgpu::BindGroup,
    depth_25d: Option<Depth25dPipelines>,
    depth_25d_bind_group: Option<(wgpu::TextureView, u64, bool, wgpu::BindGroup)>,
    cull_params_buffer: wgpu::Buffer,
    fragment_params_buffer: wgpu::Buffer,
    lights_buffer: wgpu::Buffer,
    tile_light_lists_buffer: wgpu::Buffer,
    tile_capacity: usize,
    buffer_generation: u64,
    active_lights: u32,
    tiles_x: u32,
    tiles_y: u32,
    dispatches: u64,
    depth_25d_dispatches: u64,
}

/// Parameters for one Tiled Forward+ compute light culling dispatch.
pub struct LightCullDispatch<'a> {
    pub view: Mat4,
    pub inv_projection: Mat4,
    pub viewport: [u32; 2],
    pub lights: &'a [LocalLightUniform],
}

impl TiledLightCuller {
    const INITIAL_TILE_CAPACITY: usize = 64;

    /// Construct GPU compute pipeline and storage buffers for Tiled Forward+ culling.
    pub fn new(
        device: &wgpu::Device,
        shader_cache: &mut crate::shader_cache::ShaderModuleCache,
    ) -> Self {
        Self::new_with_cache(device, shader_cache, None)
    }

    /// Construct GPU compute pipeline and storage buffers for Tiled Forward+ culling using
    /// an optional `wgpu::PipelineCache`.
    pub fn new_with_cache(
        device: &wgpu::Device,
        shader_cache: &mut crate::shader_cache::ShaderModuleCache,
        pipeline_cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let shader = shader_cache.get_or_compile(
            device,
            Some("Tiled Forward+ compute light culler"),
            LIGHT_CULL_WGSL,
        );
        let compute_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Tiled light cull compute layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: false },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Tiled light cull pipeline layout"),
            bind_group_layouts: &[Some(&compute_bind_group_layout)],
            immediate_size: 0,
        });
        let compute_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Tiled light cull compute pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: pipeline_cache,
        });
        let limits = device.limits();
        let depth_25d_supported = limits.max_compute_invocations_per_workgroup
            >= CULL_25D_WORKGROUP_SIZE * CULL_25D_WORKGROUP_SIZE
            && limits.max_compute_workgroup_size_x >= CULL_25D_WORKGROUP_SIZE
            && limits.max_compute_workgroup_size_y >= CULL_25D_WORKGROUP_SIZE;
        let depth_25d = depth_25d_supported.then(|| {
            let common_entries = [
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ];
            let layout_1x = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Tiled 2.5D light cull 1x depth layout"),
                entries: &[
                    common_entries[0],
                    common_entries[1],
                    common_entries[2],
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });
            let layout_msaa = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Tiled 2.5D light cull 4x MSAA depth layout"),
                entries: &[
                    common_entries[0],
                    common_entries[1],
                    common_entries[2],
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Depth,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: true,
                        },
                        count: None,
                    },
                ],
            });
            let pl_1x = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Tiled 2.5D light cull 1x pipeline layout"),
                bind_group_layouts: &[Some(&layout_1x)],
                immediate_size: 0,
            });
            let pl_msaa = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Tiled 2.5D light cull 4x MSAA pipeline layout"),
                bind_group_layouts: &[Some(&layout_msaa)],
                immediate_size: 0,
            });
            let pipeline_1x = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Tiled 2.5D light cull 1x compute pipeline"),
                layout: Some(&pl_1x),
                module: &shader,
                entry_point: Some("main_depth_25d"),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            });
            let pipeline_msaa = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Tiled 2.5D light cull 4x MSAA compute pipeline"),
                layout: Some(&pl_msaa),
                module: &shader,
                entry_point: Some("main_depth_25d_msaa"),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            });
            Depth25dPipelines {
                layout_1x,
                pipeline_1x,
                layout_msaa,
                pipeline_msaa,
            }
        });
        let cull_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Tiled light cull uniforms"),
            size: std::mem::size_of::<LightCullParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let fragment_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Tiled Forward+ fragment params"),
            size: std::mem::size_of::<TiledFragmentParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lights_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Tiled Forward+ local light storage"),
            size: (MAX_TILED_LIGHTS * std::mem::size_of::<LocalLightUniform>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tile_capacity = Self::INITIAL_TILE_CAPACITY;
        let tile_light_lists_buffer = Self::create_tile_buffer(device, tile_capacity);
        let compute_bind_group = Self::create_compute_bind_group(
            device,
            &compute_bind_group_layout,
            &cull_params_buffer,
            &lights_buffer,
            &tile_light_lists_buffer,
        );
        Self {
            enabled: false,
            compute_pipeline,
            compute_bind_group_layout,
            compute_bind_group,
            depth_25d,
            depth_25d_bind_group: None,
            cull_params_buffer,
            fragment_params_buffer,
            lights_buffer,
            tile_light_lists_buffer,
            tile_capacity,
            buffer_generation: 1,
            active_lights: 0,
            tiles_x: 0,
            tiles_y: 0,
            dispatches: 0,
            depth_25d_dispatches: 0,
        }
    }

    fn create_tile_buffer(device: &wgpu::Device, tile_capacity: usize) -> wgpu::Buffer {
        let size = (tile_capacity * TILE_LIGHT_LIST_STRIDE * std::mem::size_of::<u32>()) as u64;
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Tiled Forward+ tile light lists"),
            size: size.max(TILE_LIGHT_LIST_STRIDE as u64 * 4),
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    }

    fn create_compute_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        cull_params: &wgpu::Buffer,
        lights: &wgpu::Buffer,
        tile_lists: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Tiled light cull compute bind group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: cull_params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lights.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: tile_lists.as_entire_binding(),
                },
            ],
        })
    }

    /// Ensure `tile_light_lists_buffer` holds at least `tiles_x * tiles_y` tiles.
    /// Returns `true` if the buffer was reallocated (incrementing `buffer_generation`).
    pub fn ensure_tile_capacity(&mut self, device: &wgpu::Device, viewport: [u32; 2]) -> bool {
        let (tiles_x, tiles_y) = tile_grid_dims(viewport);
        let needed = (tiles_x as usize).saturating_mul(tiles_y as usize).max(1);
        if needed <= self.tile_capacity {
            return false;
        }
        self.tile_capacity = needed.next_power_of_two();
        self.tile_light_lists_buffer = Self::create_tile_buffer(device, self.tile_capacity);
        self.compute_bind_group = Self::create_compute_bind_group(
            device,
            &self.compute_bind_group_layout,
            &self.cull_params_buffer,
            &self.lights_buffer,
            &self.tile_light_lists_buffer,
        );
        self.depth_25d_bind_group = None;
        self.buffer_generation = self.buffer_generation.wrapping_add(1).max(1);
        true
    }

    /// Re-cull active lights after a completed Z-prepass using 16x16 workgroup LDS
    /// depth bounds (`tile_min_z`..`tile_max_z`) and a 32-bit occupied depth bitmask
    /// (`tile_depth_mask`), pruning lights that sit in empty depth gaps between foreground
    /// and background surfaces. Reuses the buffers already uploaded by `dispatch(...)`.
    pub fn dispatch_depth_25d(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth_view: &wgpu::TextureView,
        multisampled: bool,
    ) -> bool {
        self.dispatch_depth_25d_profiled(device, encoder, depth_view, multisampled, None)
    }

    /// Re-cull active lights after a completed Z-prepass with optional GPU compute
    /// pass timestamp writes.
    pub fn dispatch_depth_25d_profiled(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth_view: &wgpu::TextureView,
        multisampled: bool,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> bool {
        let Some(depth_25d) = self.depth_25d.as_ref() else {
            return false;
        };
        if self.tiles_x == 0 || self.tiles_y == 0 {
            return false;
        }
        let cache_hit =
            self.depth_25d_bind_group
                .as_ref()
                .is_some_and(|(view, buf_gen, msaa, _)| {
                    *view == *depth_view
                        && *buf_gen == self.buffer_generation
                        && *msaa == multisampled
                });
        if !cache_hit {
            let (layout, depth_binding) = if multisampled {
                (&depth_25d.layout_msaa, 4u32)
            } else {
                (&depth_25d.layout_1x, 3u32)
            };
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(if multisampled {
                    "Tiled 2.5D light cull 4x MSAA bind group"
                } else {
                    "Tiled 2.5D light cull 1x bind group"
                }),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.cull_params_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.lights_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.tile_light_lists_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: depth_binding,
                        resource: wgpu::BindingResource::TextureView(depth_view),
                    },
                ],
            });
            self.depth_25d_bind_group =
                Some((depth_view.clone(), self.buffer_generation, multisampled, bg));
        }
        let (_, _, _, ref bg) = *self.depth_25d_bind_group.as_ref().unwrap();
        let pipeline = if multisampled {
            &depth_25d.pipeline_msaa
        } else {
            &depth_25d.pipeline_1x
        };
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Tiled 2.5D depth-bounded light culling"),
                timestamp_writes,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.dispatch_workgroups(self.tiles_x, self.tiles_y, 1);
        }
        self.depth_25d_dispatches = self.depth_25d_dispatches.saturating_add(1);
        true
    }

    /// Upload active lights and camera frustum parameters, grow the tile buffer if needed,
    /// and encode the tiled light culling compute pass into `encoder`.
    /// Returns `true` if `tile_light_lists_buffer` was reallocated.
    pub fn dispatch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        request: LightCullDispatch<'_>,
    ) -> bool {
        let LightCullDispatch {
            view,
            inv_projection,
            viewport,
            lights,
        } = request;
        let resized = self.ensure_tile_capacity(device, viewport);
        let (tiles_x, tiles_y) = tile_grid_dims(viewport);
        let active_count = lights.len().min(MAX_TILED_LIGHTS);
        if active_count > 0 {
            queue.write_buffer(
                &self.lights_buffer,
                0,
                bytemuck::cast_slice(&lights[..active_count]),
            );
        }
        let cull_params = LightCullParams {
            view: view.to_cols_array_2d(),
            inv_projection: inv_projection.to_cols_array_2d(),
            viewport_tiles: [viewport[0].max(1), viewport[1].max(1), tiles_x, tiles_y],
            light_info: [
                active_count as u32,
                MAX_LIGHTS_PER_TILE as u32,
                TILE_SIZE,
                0,
            ],
        };
        queue.write_buffer(
            &self.cull_params_buffer,
            0,
            bytemuck::bytes_of(&cull_params),
        );
        let frag_params = TiledFragmentParams {
            tiles_x,
            tiles_y,
            light_count: active_count as u32,
            tile_size: TILE_SIZE,
        };
        queue.write_buffer(
            &self.fragment_params_buffer,
            0,
            bytemuck::bytes_of(&frag_params),
        );

        let wg_x = tiles_x.div_ceil(CULL_WORKGROUP_SIZE);
        let wg_y = tiles_y.div_ceil(CULL_WORKGROUP_SIZE);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Tiled Forward+ light culling"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.compute_pipeline);
            pass.set_bind_group(0, &self.compute_bind_group, &[]);
            pass.dispatch_workgroups(wg_x, wg_y, 1);
        }

        self.active_lights = active_count as u32;
        self.tiles_x = tiles_x;
        self.tiles_y = tiles_y;
        self.dispatches = self.dispatches.saturating_add(1);
        resized
    }

    #[inline]
    pub fn fragment_params_buffer(&self) -> &wgpu::Buffer {
        &self.fragment_params_buffer
    }

    #[inline]
    pub fn lights_buffer(&self) -> &wgpu::Buffer {
        &self.lights_buffer
    }

    #[inline]
    pub fn tile_light_lists_buffer(&self) -> &wgpu::Buffer {
        &self.tile_light_lists_buffer
    }

    #[inline]
    pub fn buffer_generation(&self) -> u64 {
        self.buffer_generation
    }

    pub fn stats(&self, supported: bool) -> TiledLightingStats {
        TiledLightingStats {
            supported,
            enabled: self.enabled,
            max_lights: MAX_TILED_LIGHTS as u32,
            active_lights: self.active_lights,
            tile_size: TILE_SIZE,
            tiles_x: self.tiles_x,
            tiles_y: self.tiles_y,
            max_lights_per_tile: MAX_LIGHTS_PER_TILE as u32,
            dispatches: self.dispatches,
            depth_25d_supported: supported && self.depth_25d.is_some(),
            depth_25d_dispatches: self.depth_25d_dispatches,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point_light(pos: [f32; 3], range: f32) -> LocalLightUniform {
        LocalLightUniform {
            position_range: [pos[0], pos[1], pos[2], range],
            color_intensity: [1.0, 1.0, 1.0, 2.0],
            direction_outer: [0.0, 0.0, -1.0, 0.0],
            inner_kind: [1.0, 0.0, 0.0, 0.0],
            area_x: [0.0; 4],
            area_y: [0.0; 4],
        }
    }

    fn tile_lights(lists: &[u32], tiles_x: u32, tx: u32, ty: u32) -> Vec<u32> {
        let base = ((ty * tiles_x + tx) as usize) * TILE_LIGHT_LIST_STRIDE;
        let count = lists[base] as usize;
        lists[base + 1..base + 1 + count].to_vec()
    }

    #[test]
    fn tiled_light_grid_dims_rounds_up_to_16px_tiles() {
        assert_eq!(tile_grid_dims([1, 1]), (1, 1));
        assert_eq!(tile_grid_dims([16, 16]), (1, 1));
        assert_eq!(tile_grid_dims([17, 32]), (2, 2));
        assert_eq!(tile_grid_dims([1920, 1080]), (120, 68));
        assert_eq!(tile_grid_dims([3840, 2160]), (240, 135));
        assert_eq!(tile_grid_dims([0, 0]), (1, 1));
    }

    #[test]
    fn tiled_light_cpu_reference_culls_behind_offscreen_and_overlapping_lights() {
        let viewport = [128, 128]; // 8x8 tiles
        let (tiles_x, tiles_y) = tile_grid_dims(viewport);
        assert_eq!((tiles_x, tiles_y), (8, 8));

        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(std::f32::consts::FRAC_PI_2, 1.0, 0.5, 100.0);
        let inv_proj = proj.inverse();

        // Light 0: centered at origin (view z = -10), radius 1.5 -> hits center tiles, not far corners.
        // Light 1: completely behind camera (world z = +20 -> view z = +10), radius 2.0 -> culled everywhere.
        // Light 2: far off-screen to the right (world x = +50, z = 0), radius 2.0 -> culled everywhere.
        // Light 3: near top-left quadrant (world x = -7, y = +7, z = 0), radius 2.0 -> hits top-left tiles only.
        // Light 4: huge light at origin (radius 25.0) -> overlaps all tiles.
        let lights = vec![
            point_light([0.0, 0.0, 0.0], 1.5),
            point_light([0.0, 0.0, 20.0], 2.0),
            point_light([50.0, 0.0, 0.0], 2.0),
            point_light([-7.0, 7.0, 0.0], 2.0),
            point_light([0.0, 0.0, 0.0], 25.0),
        ];

        let lists = cull_lights_cpu_reference(view, inv_proj, viewport, &lights);
        assert_eq!(
            lists.len(),
            (tiles_x * tiles_y) as usize * TILE_LIGHT_LIST_STRIDE
        );

        // Center tile (4, 4) sees light 0 and light 4, never 1, 2, or 3.
        let center = tile_lights(&lists, tiles_x, 4, 4);
        assert_eq!(center, vec![0, 4]);

        // Top-left tile (1, 1) sees light 3 and light 4, never 0, 1, or 2.
        let top_left = tile_lights(&lists, tiles_x, 1, 1);
        assert_eq!(top_left, vec![3, 4]);

        // Bottom-right tile (7, 7) sees only the huge light 4.
        let bottom_right = tile_lights(&lists, tiles_x, 7, 7);
        assert_eq!(bottom_right, vec![4]);

        // Lights 1 (behind camera) and 2 (far right) must never appear in any tile.
        for ty in 0..tiles_y {
            for tx in 0..tiles_x {
                let ids = tile_lights(&lists, tiles_x, tx, ty);
                assert!(
                    !ids.contains(&1),
                    "behind-camera light leaked into ({tx},{ty})"
                );
                assert!(
                    !ids.contains(&2),
                    "off-screen light leaked into ({tx},{ty})"
                );
                assert!(ids.contains(&4), "covering light missing from ({tx},{ty})");
            }
        }
    }

    #[test]
    fn tiled_light_cpu_reference_supports_orthographic_and_caps_per_tile_at_32() {
        let viewport = [64, 64]; // 4x4 tiles
        let (tiles_x, _) = tile_grid_dims(viewport);
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::orthographic_rh(-10.0, 10.0, -10.0, 10.0, 0.1, 50.0);
        let inv_proj = proj.inverse();

        // 45 overlapping lights at origin plus 1 off-screen light at x = +25.
        let mut lights = Vec::with_capacity(46);
        for _ in 0..45 {
            lights.push(point_light([0.0, 0.0, 0.0], 20.0));
        }
        lights.push(point_light([25.0, 0.0, 0.0], 2.0));

        let lists = cull_lights_cpu_reference(view, inv_proj, viewport, &lights);
        let center = tile_lights(&lists, tiles_x, 2, 2);
        assert_eq!(center.len(), MAX_LIGHTS_PER_TILE);
        assert_eq!(center, (0..32u32).collect::<Vec<_>>());
    }

    #[test]
    fn tiled_light_capabilities_disabled_on_webgl2_and_enabled_on_desktop() {
        let gl_caps = TiledLightingCapabilities::detect(
            wgpu::Backend::Gl,
            &wgpu::DownlevelCapabilities::default(),
            &wgpu::Limits::downlevel_webgl2_defaults(),
        );
        assert!(!gl_caps.supported);

        let desktop_caps = TiledLightingCapabilities::detect(
            wgpu::Backend::Metal,
            &wgpu::DownlevelCapabilities::default(),
            &wgpu::Limits::defaults(),
        );
        assert!(desktop_caps.supported);
    }

    #[test]
    fn light_cull_wgsl_25d_entry_points_validate_strict_naga() {
        let module = naga::front::wgsl::parse_str(LIGHT_CULL_WGSL).unwrap_or_else(|e| {
            panic!(
                "light_cull.wgsl parse failed:\n{}",
                e.emit_to_string(LIGHT_CULL_WGSL)
            )
        });
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("light_cull.wgsl must pass strict WebGPU validation");
        let names: Vec<&str> = module
            .entry_points
            .iter()
            .map(|ep| ep.name.as_str())
            .collect();
        assert!(names.contains(&"main"));
        assert!(names.contains(&"main_depth_25d"));
        assert!(names.contains(&"main_depth_25d_msaa"));
    }

    #[test]
    fn tiled_light_25d_cpu_reference_prunes_empty_depth_gap_between_foreground_and_background() {
        let viewport = [64, 64]; // 4x4 tiles
        let (tiles_x, _) = tile_grid_dims(viewport);
        let view = Mat4::look_at_rh(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
        let proj = Mat4::perspective_rh(std::f32::consts::FRAC_PI_2, 1.0, 0.5, 100.0);
        let inv_proj = proj.inverse();
        let ndc_depth = |dist: f32| {
            let clip = proj * Vec4::new(0.0, 0.0, -dist, 1.0);
            clip.z / clip.w
        };
        let d_fg = ndc_depth(3.0);
        let d_bg = ndc_depth(25.0);

        // Tile (2, 2) covers pixels [32..48, 32..48]: left half at z=3, right half at z=25.
        // Tile (0, 0) is sky-only (depth = 1.0).
        let mut depth = vec![1.0_f32; (viewport[0] * viewport[1]) as usize];
        for py in 32..48 {
            for px in 32..48 {
                depth[(py * viewport[0] + px) as usize] = if px < 40 { d_fg } else { d_bg };
            }
        }

        // Light 0: touches foreground surface (z = -3.2, r = 1.5).
        // Light 1: sits strictly in the empty depth gap between z=3 and z=25 (z = -14.0, r = 2.0).
        // Light 2: touches background surface (z = -24.5, r = 1.5).
        let lights = vec![
            point_light([0.5, -0.5, -3.2], 1.5),
            point_light([2.0, -2.0, -14.0], 2.0),
            point_light([4.0, -4.0, -24.5], 1.5),
        ];

        let frustum_lists = cull_lights_cpu_reference(view, inv_proj, viewport, &lights);
        let depth_25d_lists =
            cull_lights_25d_cpu_reference(view, inv_proj, viewport, &depth, &lights);

        // Frustum-only sees all 3 lights in tile (2, 2).
        let frustum_tile = tile_lights(&frustum_lists, tiles_x, 2, 2);
        assert_eq!(frustum_tile, vec![0, 1, 2]);

        // 2.5D depth-bounded prunes gap Light 1 while keeping foreground Light 0 & background Light 2.
        let depth_tile = tile_lights(&depth_25d_lists, tiles_x, 2, 2);
        assert_eq!(depth_tile, vec![0, 2]);

        // Sky-only tile (0, 0) has 0 lights under 2.5D culling.
        assert!(tile_lights(&depth_25d_lists, tiles_x, 0, 0).is_empty());
    }

    #[cfg(feature = "native")]
    #[test]
    fn tiled_light_25d_live_gpu_prunes_depth_gap_and_matches_cpu_and_rendered_pixels() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }))
        else {
            return;
        };
        let Ok((device, queue)) = pollster::block_on(
            adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("Tiled 2.5D GPU test device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::defaults()
                    .using_resolution(adapter.limits())
                    .using_alignment(adapter.limits()),
                memory_hints: wgpu::MemoryHints::default(),
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
            }),
        ) else {
            return;
        };

        // 1. Render a real Depth24Plus hardware depth texture with foreground (z=3) on left half
        //    and background (z=25) on right half of the center tile, then dispatch 2.5D light cull.
        let viewport = [64u32, 64u32];
        let (tiles_x, tiles_y) = tile_grid_dims(viewport);
        let view = Mat4::look_at_rh(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y);
        let proj = Mat4::perspective_rh(std::f32::consts::FRAC_PI_2, 1.0, 0.5, 100.0);
        let inv_proj = proj.inverse();
        let ndc_depth = |dist: f32| {
            let clip = proj * Vec4::new(0.0, 0.0, -dist, 1.0);
            clip.z / clip.w
        };
        let d_fg = ndc_depth(3.0);
        let d_bg = ndc_depth(25.0);

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("2.5D test depth"),
            size: wgpu::Extent3d {
                width: viewport[0],
                height: viewport[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth24Plus,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&Default::default());

        // Populate Depth24Plus: tile (2, 2) [32..48, 32..48] has left half at d_fg, right half at d_bg.
        let depth_fill_wgsl = format!(
            r#"
            @vertex fn vs(@builtin(vertex_index) idx: u32) -> @builtin(position) vec4<f32> {{
                let pts = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
                return vec4<f32>(pts[idx], 0.0, 1.0);
            }}
            @fragment fn fs(@builtin(position) pos: vec4<f32>) -> @builtin(frag_depth) f32 {{
                let px = u32(floor(pos.x));
                let py = u32(floor(pos.y));
                if px >= 32u && px < 48u && py >= 32u && py < 48u {{
                    return select({d_bg:.8}, {d_fg:.8}, px < 40u);
                }}
                return 1.0;
            }}
            "#
        );
        let fill_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("2.5D depth fill"),
            source: wgpu::ShaderSource::Wgsl(depth_fill_wgsl.into()),
        });
        let fill_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let fill_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&fill_pl),
            vertex: wgpu::VertexState {
                module: &fill_mod,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &fill_mod,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth24Plus,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let lights = vec![
            point_light([0.5, -0.5, -3.2], 1.5),
            point_light([2.0, -2.0, -14.0], 2.0),
            point_light([4.0, -4.0, -24.5], 1.5),
        ];

        let mut shader_cache = crate::shader_cache::ShaderModuleCache::default();
        let mut culler = TiledLightCuller::new(&device, &mut shader_cache);
        culler.enabled = true;
        assert!(culler.stats(true).depth_25d_supported);

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Fill depth for 2.5D cull test"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_pipeline(&fill_pipe);
            rpass.draw(0..3, 0..1);
        }
        culler.dispatch(
            &device,
            &queue,
            &mut encoder,
            LightCullDispatch {
                view,
                inv_projection: inv_proj,
                viewport,
                lights: &lights,
            },
        );
        assert!(culler.dispatch_depth_25d(&device, &mut encoder, &depth_view, false));
        assert_eq!(culler.stats(true).depth_25d_dispatches, 1);

        let total_words = (tiles_x * tiles_y) as usize * TILE_LIGHT_LIST_STRIDE;
        let byte_len = (total_words * std::mem::size_of::<u32>()) as u64;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("2.5D tile list readback"),
            size: byte_len,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_buffer_to_buffer(culler.tile_light_lists_buffer(), 0, &readback, 0, byte_len);
        queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let gpu_lists: Vec<u32> = bytemuck::cast_slice(&slice.get_mapped_range().unwrap()).to_vec();
        readback.unmap();

        let mut cpu_depth = vec![1.0_f32; (viewport[0] * viewport[1]) as usize];
        for py in 32..48 {
            for px in 32..48 {
                cpu_depth[(py * viewport[0] + px) as usize] = if px < 40 { d_fg } else { d_bg };
            }
        }
        let cpu_lists =
            cull_lights_25d_cpu_reference(view, inv_proj, viewport, &cpu_depth, &lights);
        for ty in 0..tiles_y {
            for tx in 0..tiles_x {
                assert_eq!(
                    tile_lights(&gpu_lists, tiles_x, tx, ty),
                    tile_lights(&cpu_lists, tiles_x, tx, ty),
                    "GPU 2.5D tile ({tx},{ty}) light list must match CPU reference"
                );
            }
        }
        assert_eq!(
            tile_lights(&gpu_lists, tiles_x, 2, 2),
            vec![0, 2],
            "GPU 2.5D must prune gap Light 1 while keeping foreground Light 0 & background Light 2"
        );
        assert!(
            tile_lights(&gpu_lists, tiles_x, 0, 0).is_empty(),
            "sky-only tile must have 0 lights"
        );

        // 2. End-to-end SceneRenderer visual parity: Z-prepass + 2.5D Forward+ vs frustum-only.
        let Ok(mut renderer) =
            pollster::block_on(crate::SceneRenderer::create_native_offscreen([128, 128]))
        else {
            return;
        };
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer
            .set_camera(
                &serde_json::json!({
                    "projection": "perspective",
                    "target": [0.0, 0.0, -10.0],
                    "yaw": 0.0,
                    "pitch": 0.0,
                    "distance": 10.0,
                    "ortho_height": 8.0,
                    "fov_y": 1.0,
                    "near": 0.5,
                    "far": 100.0
                })
                .to_string(),
            )
            .unwrap();
        let scene: Vec<engine_core::RenderEntity> = serde_json::from_value(serde_json::json!([
            {
                "id": "e1000000-0000-4000-8000-000000000001",
                "label": "ForegroundPillar",
                "kind": "box",
                "translation": [-0.8, 0.0, -3.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.5, 3.0, 0.5],
                "color": [0.85, 0.85, 0.85],
                "role": "object",
                "active": true
            },
            {
                "id": "e1000000-0000-4000-8000-000000000002",
                "label": "BackgroundWall",
                "kind": "box",
                "translation": [0.0, 0.0, -25.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [30.0, 30.0, 0.5],
                "color": [0.85, 0.85, 0.85],
                "role": "object",
                "active": true
            },
            {
                "id": "e1000000-0000-4000-8000-000000000003",
                "label": "ForegroundLight",
                "kind": "none",
                "translation": [-0.5, 0.0, -2.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "light",
                "active": true,
                "light": { "kind": "point", "color": [1.0, 0.2, 0.1], "intensity": 8.0, "range": 3.0, "cast_shadows": false }
            },
            {
                "id": "e1000000-0000-4000-8000-000000000004",
                "label": "GapLight",
                "kind": "none",
                "translation": [0.0, 0.0, -14.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "light",
                "active": true,
                "light": { "kind": "point", "color": [0.1, 1.0, 0.1], "intensity": 10.0, "range": 2.5, "cast_shadows": false }
            },
            {
                "id": "e1000000-0000-4000-8000-000000000005",
                "label": "BackgroundLight",
                "kind": "none",
                "translation": [1.5, 0.0, -23.5],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "light",
                "active": true,
                "light": { "kind": "point", "color": [0.1, 0.3, 1.0], "intensity": 12.0, "range": 4.0, "cast_shadows": false }
            }
        ]))
        .unwrap();

        renderer.set_tiled_lighting_enabled(true);
        renderer.set_depth_prepass_enabled(false);
        renderer.draw_entities(&scene, &[]).unwrap();
        let frustum_frame = renderer.capture_rgba().unwrap();
        assert_eq!(renderer.tiled_lighting_stats().depth_25d_dispatches, 0);

        renderer.set_depth_prepass_enabled(true);
        renderer.draw_entities(&scene, &[]).unwrap();
        let depth_25d_frame = renderer.capture_rgba().unwrap();
        assert!(
            renderer.tiled_lighting_stats().depth_25d_dispatches >= 1,
            "Z-prepass + Tiled Forward+ must dispatch 2.5D depth-bounded light culling"
        );
        let max_diff = frustum_frame
            .rgba
            .iter()
            .zip(&depth_25d_frame.rgba)
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(
            max_diff <= 1,
            "2.5D Forward+ rendered pixels must match frustum-only within 1/255, got max_diff={max_diff}"
        );
    }
}
