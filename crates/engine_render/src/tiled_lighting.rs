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

/// Compute workgroup edge length (8x8 = 64 tiles per workgroup, 1 thread per tile).
pub const CULL_WORKGROUP_SIZE: u32 = 8;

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

/// GPU resource owner for Tiled Forward+ compute light culling.
pub struct TiledLightCuller {
    pub enabled: bool,
    compute_pipeline: wgpu::ComputePipeline,
    compute_bind_group_layout: wgpu::BindGroupLayout,
    compute_bind_group: wgpu::BindGroup,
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
        self.buffer_generation = self.buffer_generation.wrapping_add(1).max(1);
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
}
