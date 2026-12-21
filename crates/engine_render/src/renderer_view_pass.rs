//! Per-view batching, sorting, GPU staging uploads, and render-pass recording.
use super::*;

#[derive(Clone, Copy)]
enum CameraOpaquePass {
    Color,
    SoftDepth,
    Outline { normals: bool },
}

struct OpaquePassContext<'a> {
    batches: &'a [Batch],
    order: &'a [usize],
    instances: &'a [Instance],
    instance_world_bounds: &'a [(Vec3, Vec3)],
    frustum: Option<&'a gpu_bounds::FrustumPlanes>,
    mode: CameraOpaquePass,
}

/// Returns true when every instance in an opaque batch is single-sided, non-cutout,
/// positive-determinant, and non-LOD-fading so hardware backface culling and early-Z apply.
pub(super) fn batch_cull_back(material: &MaterialKey, instances: &[Instance]) -> bool {
    material.parameters[4] == 0
        && instances
            .iter()
            .all(|inst| inst.material[3] == 0. && inst.normal[0][3] == 0.)
}

/// Compute a batch's conservative world AABB once per frame. For multi-instance
/// dynamic batches, populate `instance_world_bounds[start..end]` (parallelized
/// when `>= 1024` instances) so color, soft-depth, outline, and shadow passes
/// reuse precomputed per-instance world bounds without recomputing `transform_aabb`.
pub(super) fn compute_batch_world_bounds(
    local_bounds: (Vec3, Vec3),
    instances: &[Instance],
    start: usize,
    end: usize,
    instance_world_bounds: &mut Vec<(Vec3, Vec3)>,
) -> (Vec3, Vec3) {
    let (lmin, lmax) = local_bounds;
    let slice = &instances[start..end];
    if slice.len() == 1 {
        return gpu_bounds::transform_aabb(lmin, lmax, Mat4::from_cols_array_2d(&slice[0].model));
    }
    if instance_world_bounds.len() < end {
        instance_world_bounds.resize(end, (Vec3::ZERO, Vec3::ZERO));
    }
    let out = &mut instance_world_bounds[start..end];
    if slice.len() >= 1024 && crate::parallel::worker_count() > 1 {
        crate::parallel::for_each_chunk_mut(out, 256, |offset, chunk| {
            for (i, dst) in chunk.iter_mut().enumerate() {
                *dst = gpu_bounds::transform_aabb(
                    lmin,
                    lmax,
                    Mat4::from_cols_array_2d(&slice[offset + i].model),
                );
            }
        });
    } else {
        for (dst, inst) in out.iter_mut().zip(slice) {
            *dst = gpu_bounds::transform_aabb(lmin, lmax, Mat4::from_cols_array_2d(&inst.model));
        }
    }
    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
    for &(imin, imax) in out.iter() {
        bmin = bmin.min(imin);
        bmax = bmax.max(imax);
    }
    (bmin, bmax)
}

fn batch_nearest_dist_sq(bounds: Option<(Vec3, Vec3)>, eye: Vec3) -> f32 {
    let Some((bmin, bmax)) = bounds else {
        return f32::INFINITY;
    };
    if !bmin.is_finite() || !bmax.is_finite() || !eye.is_finite() {
        return f32::INFINITY;
    }
    let closest = eye.clamp(bmin, bmax);
    let dist_sq = (eye - closest).length_squared();
    if dist_sq.is_finite() {
        dist_sq
    } else {
        f32::INFINITY
    }
}

/// Compute deterministic front-to-back indices over opaque (`!blended`) 3D batches,
/// ordered ascending by squared distance from `eye` to each batch's nearest AABB point.
/// Batches without finite `world_bounds` sort deterministically at `f32::INFINITY`,
/// and equal-distance ties always preserve original batch index order.
pub(super) fn order_opaque_batches_front_to_back(
    batches: &[Batch],
    eye: Vec3,
    out_indices: &mut Vec<usize>,
) {
    out_indices.clear();
    out_indices.extend(
        batches
            .iter()
            .enumerate()
            .filter_map(|(index, batch)| (!batch.blended).then_some(index)),
    );
    if out_indices.len() > 1 {
        out_indices.sort_unstable_by(|&a, &b| {
            let da = batch_nearest_dist_sq(batches[a].world_bounds, eye);
            let db = batch_nearest_dist_sq(batches[b].world_bounds, eye);
            da.total_cmp(&db).then_with(|| a.cmp(&b))
        });
    }
}

impl SceneRenderer {
    pub(super) fn quad_texture(&self, batch: &sprites::QuadBatch<'_>) -> &wgpu::BindGroup {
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
        self.draw_mesh_batch_range_stateful(
            pass,
            batch,
            soft,
            weighted,
            state,
            batch.start..batch.end,
        );
    }

    fn draw_mesh_batch_range_stateful(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        soft: bool,
        weighted: Option<oit::Phase>,
        state: &mut BatchPassState,
        range: std::ops::Range<u32>,
    ) {
        if range.is_empty() {
            return;
        }
        let use_culled = !batch.blended && !soft && weighted.is_none() && batch.cull_back;
        if state.program != Some(batch.material.program) || state.cull_back != Some(use_culled) {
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
                } else if use_culled {
                    &pipelines.opaque_culled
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
                } else if use_culled {
                    &self.scene_pipelines().opaque_culled
                } else {
                    &self.scene_pipelines().opaque
                });
            }
            state.program = Some(batch.material.program);
            state.cull_back = Some(use_culled);
        }
        self.draw_geometry_batch_range_stateful(pass, batch, false, state, range);
    }

    fn draw_outline_batch_range_stateful(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        normals: bool,
        state: &mut BatchPassState,
        range: std::ops::Range<u32>,
    ) {
        if range.is_empty() {
            return;
        }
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
        self.draw_geometry_batch_range_stateful(pass, batch, false, state, range);
    }

    /// Draw opaque/cutout 3D batches for the camera color, soft-depth, or outline pass
    /// in `ctx.order`, culling conservative `world_bounds` strictly outside `ctx.frustum`.
    /// Returns `(drawn_batches, culled_draws, culled_instances)`.
    fn draw_camera_opaque_batches(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        ctx: &OpaquePassContext<'_>,
        state: &mut BatchPassState,
    ) -> (u32, u32, u32) {
        let mut drawn_batches = 0u32;
        let mut culled_draws = 0u32;
        let mut culled_instances = 0u32;
        for &batch_index in ctx.order {
            let batch = &ctx.batches[batch_index];
            let draw_range =
                |pass: &mut wgpu::RenderPass<'_>,
                 state: &mut BatchPassState,
                 range: std::ops::Range<u32>| match ctx.mode {
                    CameraOpaquePass::Color => {
                        self.draw_mesh_batch_range_stateful(pass, batch, false, None, state, range);
                    }
                    CameraOpaquePass::SoftDepth => {
                        self.draw_mesh_batch_range_stateful(pass, batch, true, None, state, range);
                    }
                    CameraOpaquePass::Outline { normals } => {
                        self.draw_outline_batch_range_stateful(pass, batch, normals, state, range);
                    }
                };
            let Some(frustum) = ctx.frustum else {
                draw_range(pass, state, batch.start..batch.end);
                drawn_batches = drawn_batches.saturating_add(1);
                continue;
            };
            let Some((bmin, bmax)) = batch.world_bounds else {
                draw_range(pass, state, batch.start..batch.end);
                drawn_batches = drawn_batches.saturating_add(1);
                continue;
            };
            match frustum.classify_aabb(bmin, bmax) {
                gpu_bounds::FrustumContainment::Outside => {
                    culled_draws = culled_draws.saturating_add(1);
                    culled_instances =
                        culled_instances.saturating_add(batch.end.saturating_sub(batch.start));
                    continue;
                }
                gpu_bounds::FrustumContainment::Inside => {
                    draw_range(pass, state, batch.start..batch.end);
                    drawn_batches = drawn_batches.saturating_add(1);
                    continue;
                }
                gpu_bounds::FrustumContainment::Intersecting => {}
            }
            if batch.static_instances.is_none() && batch.end.saturating_sub(batch.start) > 1 {
                let mut run_start: Option<u32> = None;
                let mut drew_any = false;
                let fallback_bounds = (batch.end as usize > ctx.instance_world_bounds.len())
                    .then(|| self.geometry(&batch.geometry).local_bounds);
                for idx in batch.start..batch.end {
                    let (imin, imax) = ctx
                        .instance_world_bounds
                        .get(idx as usize)
                        .copied()
                        .unwrap_or_else(|| {
                            let (lmin, lmax) = fallback_bounds.unwrap();
                            gpu_bounds::transform_aabb(
                                lmin,
                                lmax,
                                Mat4::from_cols_array_2d(&ctx.instances[idx as usize].model),
                            )
                        });
                    if frustum.intersects_aabb(imin, imax) {
                        if run_start.is_none() {
                            run_start = Some(idx);
                        }
                    } else {
                        culled_instances = culled_instances.saturating_add(1);
                        if let Some(start) = run_start.take() {
                            draw_range(pass, state, start..idx);
                            drew_any = true;
                        }
                    }
                }
                if let Some(start) = run_start {
                    draw_range(pass, state, start..batch.end);
                    drew_any = true;
                }
                if drew_any {
                    drawn_batches = drawn_batches.saturating_add(1);
                } else {
                    culled_draws = culled_draws.saturating_add(1);
                }
            } else {
                draw_range(pass, state, batch.start..batch.end);
                drawn_batches = drawn_batches.saturating_add(1);
            }
        }
        (drawn_batches, culled_draws, culled_instances)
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
        self.draw_geometry_batch_range_stateful(pass, batch, shadow, state, batch.start..batch.end);
    }

    fn draw_geometry_batch_range_stateful(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        shadow: bool,
        state: &mut BatchPassState,
        range: std::ops::Range<u32>,
    ) {
        if range.is_empty() {
            return;
        }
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
        pass.draw_indexed(0..mesh.count, 0, range);
    }

    /// Record all shadow-casting batches intersecting `projection`'s frustum
    /// (orthographic directional cascade or perspective local light face).
    /// Skinned, morphed, and vertex-deformed batches carry `world_bounds = None`
    /// and are drawn conservatively without culling. Returns `(culled_draws, culled_instances)`.
    fn draw_shadow_frustum_batches(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batches: &[Batch],
        instances: &[Instance],
        instance_world_bounds: &[(Vec3, Vec3)],
        projection: Mat4,
        state: &mut BatchPassState,
    ) -> (u32, u32) {
        let frustum = gpu_bounds::FrustumPlanes::new(projection);
        let mut culled_draws = 0u32;
        let mut culled_instances = 0u32;
        for batch in batches
            .iter()
            .filter(|batch| !batch.blended && batch.casts_shadow)
        {
            let Some((bmin, bmax)) = batch.world_bounds else {
                self.draw_geometry_batch_stateful(pass, batch, true, state);
                continue;
            };
            match frustum.classify_aabb(bmin, bmax) {
                gpu_bounds::FrustumContainment::Outside => {
                    culled_draws = culled_draws.saturating_add(1);
                    culled_instances =
                        culled_instances.saturating_add(batch.end.saturating_sub(batch.start));
                    continue;
                }
                gpu_bounds::FrustumContainment::Inside => {
                    self.draw_geometry_batch_stateful(pass, batch, true, state);
                    continue;
                }
                gpu_bounds::FrustumContainment::Intersecting => {}
            }
            if batch.static_instances.is_none() && batch.end.saturating_sub(batch.start) > 1 {
                let mut run_start: Option<u32> = None;
                let mut drew_any = false;
                let fallback_bounds = (batch.end as usize > instance_world_bounds.len())
                    .then(|| self.geometry(&batch.geometry).local_bounds);
                for idx in batch.start..batch.end {
                    let (imin, imax) = instance_world_bounds
                        .get(idx as usize)
                        .copied()
                        .unwrap_or_else(|| {
                            let (lmin, lmax) = fallback_bounds.unwrap();
                            gpu_bounds::transform_aabb(
                                lmin,
                                lmax,
                                Mat4::from_cols_array_2d(&instances[idx as usize].model),
                            )
                        });
                    if frustum.intersects_aabb(imin, imax) {
                        if run_start.is_none() {
                            run_start = Some(idx);
                        }
                    } else {
                        culled_instances = culled_instances.saturating_add(1);
                        if let Some(start) = run_start.take() {
                            self.draw_geometry_batch_range_stateful(
                                pass,
                                batch,
                                true,
                                state,
                                start..idx,
                            );
                            drew_any = true;
                        }
                    }
                }
                if let Some(start) = run_start {
                    self.draw_geometry_batch_range_stateful(
                        pass,
                        batch,
                        true,
                        state,
                        start..batch.end,
                    );
                    drew_any = true;
                }
                if !drew_any {
                    culled_draws = culled_draws.saturating_add(1);
                }
            } else {
                self.draw_geometry_batch_stateful(pass, batch, true, state);
            }
        }
        (culled_draws, culled_instances)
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
    pub(super) fn draw_view(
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
        staging.containers.mesh_particles.clear();
        if particle_instances.iter().any(|p| p.mesh.is_some()) {
            particles::fill_meshes_sorted_into(
                particle_instances,
                &hidden_emitters,
                &mut staging.containers.mesh_particles,
            )
            .map_err(error)?;
        }
        let mesh_particles: &[RenderEntity] = &staging.containers.mesh_particles;
        // Bound source complexity before expanding repeated imported geometry.
        let mut particle_triangles = 0usize;
        for p in mesh_particles {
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
            lighting2d::extract_if_active_for_view_into(
                entities,
                Some(self.view_projection),
                &mut staging.containers.lighting2d_scratch,
            )
            .map_err(error)?
        } else {
            false
        };
        let view_camera = self.effective_camera();
        let view_aspect = self.aspect();
        let view_projection = view_camera.matrix(view_aspect);
        let view_frustum = view_projection
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite())
            .then(|| gpu_bounds::FrustumPlanes::new(view_projection));
        let sprite_batches = Arc::clone(&self.sprite_batches);
        let mut sprite_quads: BorrowedVecLease<'_, sprites::Quad<'static>, sprites::Quad<'_>> =
            BorrowedVecLease::new(&mut staging.containers.sprite_quads);
        let sprite_statistics = if presence.sprite_or_tilemap || !sprite_batches.batches.is_empty()
        {
            #[cfg(feature = "allocation-tracing")]
            let _preparation = crate::allocation_probe::PreparationScope::new(0);
            let mut sprite_batch_chunks: BorrowedChunkVecLease<
                '_,
                sprites::Quad<'static>,
                sprites::Quad<'_>,
            > = BorrowedChunkVecLease::new(&mut staging.containers.sprite_batch_chunks);
            let mut statistics = if presence.sprite_or_tilemap {
                sprites::extract_visible_quads_into_with_scratch(
                    entities,
                    view_projection,
                    &mut sprite_quads,
                    &mut sprite_batch_chunks,
                )
                .map_err(error)?
            } else {
                sprites::VisibilityStatistics::default()
            };
            if !sprite_batches.batches.is_empty() {
                sprites::append_validated_batch_quads_with_scratch(
                    &sprite_batches,
                    Some(view_projection),
                    &mut sprite_quads,
                    &mut sprite_batch_chunks,
                    &mut statistics,
                )
                .map_err(error)?;
            }
            statistics
        } else {
            sprites::VisibilityStatistics::default()
        };
        for batch in &sprite_batches.batches {
            if !self.textures.contains_key(&batch.texture)
                && batch.instances.iter().any(|inst| inst.tint[3] > 0.)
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
                        let emissive_tex = entity
                            .light2d_receiver
                            .as_ref()
                            .and_then(|r| r.emissive_texture.as_deref());
                        let normal_id = match normal {
                            Some(id) => Some(
                                self.textures
                                    .get_id(id)
                                    .ok_or_else(|| texture_not_loaded_error(id))?,
                            ),
                            None => None,
                        };
                        let emissive_tex_id = match emissive_tex {
                            Some(id) => Some(
                                self.textures
                                    .get_id(id)
                                    .ok_or_else(|| texture_not_loaded_error(id))?,
                            ),
                            None => None,
                        };
                        let receiver_material =
                            sprites::SpriteReceiverMaterial::from_entity(entity);
                        let cache_key = (
                            surface.map(|s| s as *const engine_model::SurfaceDefinition as usize),
                            normal_id,
                            emissive_tex_id,
                            receiver_material,
                        );
                        if let std::collections::hash_map::Entry::Vacant(slot) =
                            sprite_material_cache.entry(cache_key)
                        {
                            let key = self.sprite_material(
                                surface,
                                normal,
                                emissive_tex,
                                receiver_material,
                                true,
                            )?;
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
            particles::fill_frame_with_view(
                particle_instances,
                &view_camera,
                view_aspect,
                view_projection,
                view_frustum,
                &hidden_emitters,
                &effect_surfaces,
                &mut particle_frame,
            )
            .map_err(error)?;
        }
        self.decal_receiver_visits = 0;
        let mut decal_input = 0usize;
        let mut decal_output = 0usize;
        let mut culled_decals = 0u32;
        if presence.decal {
            let receivers = decal_receivers::Receivers::collect(entities).map_err(error)?;
            self.decal_receiver_visits = receivers.visited;
            let decal_frustum = view_frustum;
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
                if !decals::is_visible(owner, decal_frustum.as_ref()) {
                    culled_decals = culled_decals.saturating_add(1);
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
        self.culled_decals = culled_decals;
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
        self.culled_trails = trail_statistics.culled_strips as u32;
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
        self.culled_particles = particle_frame.frustum_culled as u32;
        self.particle_hidden = particle_frame.hidden;
        sprite_quads.extend(particle_frame.xy.drain(..));
        // Every quad in `sprite_quads` was already clip-tested against `view_projection`
        // during sprite/tilemap/batch/XY-particle extraction; skip redundant AABB rescanning.
        self.sprite_culled_quads = (self.sprite_visibility.culled_sprites as u32)
            .saturating_add(self.sprite_visibility.culled_tile_quads as u32);
        sprites::sort_quads_with_scratch(
            &mut sprite_quads,
            &mut staging.containers.sprite_sort_keys,
        );
        // Cutout pixel sprites leave the transparent painter list for the opaque pass.
        // The stable sort keeps painter order inside each group, and the cutout group
        // follows the blend group so one instance buffer serves both.
        let blend_count = if presence.pixel_sprite {
            let is_cutout = |quad: &sprites::Quad<'_>| quad.instance.pixel[2] > 0.5;
            if sprite_quads.iter().any(is_cutout) {
                sprite_quads.sort_by_key(is_cutout);
                sprite_quads.partition_point(|quad| !is_cutout(quad))
            } else {
                sprite_quads.len()
            }
        } else {
            sprite_quads.len()
        };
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
            let max_chunk = staging::max_elements::<sprites::Instance>();
            if sprite_quads.len() <= max_chunk {
                staging::reserve_bounded(&mut staging.uploads.sprites, sprite_quads.len());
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
                staging::reserve_bounded(&mut staging.uploads.sprites, max_chunk);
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
                                group_map.insert(group_key, slot);
                                slot
                            };
                            last_group = Some((group_key, slot));
                            slot
                        };
                        group_lists.push(slot, instance);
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
                            group_map.insert(group_key, slot);
                            slot
                        };
                        last_group = Some((group_key, slot));
                        slot
                    };
                    group_lists.push(slot, instance);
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
        staging::reserve_bounded(instances, group_lists.total_len());
        let batches = &mut staging.containers.batches;
        let group_order = &mut staging.containers.group_order;
        group_order.extend(0..group_keys.len());
        let programs = self.programs.borrow();
        if group_order.len() > 1 {
            group_order.sort_unstable_by(|&a, &b| {
                let (ga, ma, sa) = &group_keys[a];
                let (gb, mb, sb) = &group_keys[b];
                self.cmp_geometry(*ga, *gb)
                    .then_with(|| self.cmp_material_key(&programs, ma, mb))
                    .then_with(|| sa.cmp(sb))
            });
        }
        batches.reserve(group_order.len());
        for &slot in group_order.iter() {
            let (geometry, material, skin) = group_keys[slot];
            let start = instances.len() as u32;
            group_lists.extend_into(slot, instances);
            let end = instances.len() as u32;
            let has_vertex_program = material
                .program
                .is_some_and(|id| programs.programs.by_id(id).source.vertex.is_some());
            let world_bounds = if skin.is_some()
                || matches!(geometry, Geometry::Morphed(..))
                || has_vertex_program
                || start == end
            {
                None
            } else {
                Some(compute_batch_world_bounds(
                    self.geometry(&geometry).local_bounds,
                    instances,
                    start as usize,
                    end as usize,
                    &mut staging.containers.instance_world_bounds,
                ))
            };
            let cull_back = batch_cull_back(&material, &instances[start as usize..end as usize]);
            batches.push(Batch {
                static_instances: None,
                casts_shadow: true,
                world_bounds,
                skin,
                material,
                material_slot: 0,
                blended: false,
                cull_back,
                geometry,
                start,
                end,
            });
        }
        drop(programs);
        let static_count = if presence.instance_set || !self.instance_sets.is_empty() {
            self.append_instance_sets(entities, &environment, batches)?
        } else {
            self.instance_set_receipts.clear();
            0
        };
        if presence.instance_burst {
            self.append_bursts(
                entities,
                &environment,
                instances,
                &mut staging.containers.instance_world_bounds,
                batches,
            )?;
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
            let has_vertex_program = material.program.is_some_and(|id| {
                self.programs
                    .borrow()
                    .programs
                    .by_id(id)
                    .source
                    .vertex
                    .is_some()
            });
            let world_bounds = if skin.is_some()
                || matches!(geometry, Geometry::Morphed(..))
                || has_vertex_program
            {
                None
            } else {
                let (lmin, lmax) = self.geometry(&geometry).local_bounds;
                Some(gpu_bounds::transform_aabb(
                    lmin,
                    lmax,
                    Mat4::from_cols_array_2d(&instance.model),
                ))
            };
            let start = instances.len() as u32;
            instances.push(instance);
            batches.push(Batch {
                static_instances: None,
                casts_shadow: true,
                world_bounds,
                geometry,
                material,
                material_slot: 0,
                skin,
                blended: true,
                cull_back: false,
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
        particles::sort_transparent_with_scratch(
            &mut transparent_order,
            &mut staging.containers.transparent_sort_order,
        );
        let mut transparent_draws: BorrowedVecLease<
            '_,
            TransparentDraw<'static>,
            TransparentDraw<'_>,
        > = BorrowedVecLease::new(&mut staging.containers.transparent_draws);
        let billboard_instances = &mut staging.uploads.billboards;
        staging::reserve_bounded(billboard_instances, particle_frame.billboards.len());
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
                            emissive_texture: None,
                            receiver_material: sprites::SpriteReceiverMaterial::default(),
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
                                           normal: Option<&str>,
                                           emissive_tex: Option<&str>,
                                           receiver_material: sprites::SpriteReceiverMaterial,
                                           allow_sprite_domain: bool|
         -> Result<usize, RenderError> {
            let normal_id = match normal {
                Some(id) => Some(
                    self.textures
                        .get_id(id)
                        .ok_or_else(|| texture_not_loaded_error(id))?,
                ),
                None => None,
            };
            let emissive_tex_id = match emissive_tex {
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
                emissive_tex_id,
                receiver_material,
            );
            if let Some(&idx) = sprite_material_cache.get(&cache_key) {
                if !allow_sprite_domain
                    && let Some(program_id) = sprite_materials[idx].program
                    && self
                        .programs
                        .borrow()
                        .programs
                        .by_id(program_id)
                        .source
                        .domain
                        != engine_assets::ProgramDomain::Surface
                {
                    return Err(error("Shader program domain does not match its binding"));
                }
                sprite_material_used[idx] = true;
                return Ok(idx);
            }
            let key = self.sprite_material(
                surface,
                normal,
                emissive_tex,
                receiver_material,
                allow_sprite_domain,
            )?;
            let idx = sprite_materials.len();
            sprite_materials.push(key);
            sprite_material_used.push(true);
            sprite_material_cache.insert(cache_key, idx);
            Ok(idx)
        };
        let xy_materials = &mut staging.containers.xy_materials;
        for draw in xy_draws.iter() {
            let idx = match draw {
                trails::XyDraw::Quads(batch) => resolve_sprite_material(
                    batch.surface,
                    batch.normal_texture,
                    batch.emissive_texture,
                    batch.receiver_material,
                    true,
                )?,
                trails::XyDraw::Trail(batch) => resolve_sprite_material(
                    batch.surface,
                    None,
                    None,
                    sprites::SpriteReceiverMaterial::default(),
                    false,
                )?,
            };
            xy_materials.push(idx);
        }
        let cutout_materials = &mut staging.containers.cutout_materials;
        for batch in cutout_batches.iter() {
            cutout_materials.push(resolve_sprite_material(
                batch.surface,
                batch.normal_texture,
                batch.emissive_texture,
                batch.receiver_material,
                true,
            )?);
        }
        let transparent_materials = &mut staging.containers.transparent_materials;
        for draw in transparent_draws.iter() {
            let idx = match draw {
                TransparentDraw::Mesh(_) => None,
                TransparentDraw::Particles(batch) => Some(resolve_sprite_material(
                    batch.surface,
                    None,
                    None,
                    sprites::SpriteReceiverMaterial::default(),
                    false,
                )?),
                TransparentDraw::Trail(batch) => Some(resolve_sprite_material(
                    batch.surface,
                    None,
                    None,
                    sprites::SpriteReceiverMaterial::default(),
                    false,
                )?),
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
        let (cascade_count, directional_size, directional_w, directional_h) =
            self.directional_shadow_layout(self.shadow_settings.as_ref());
        let casters = batches
            .iter()
            .any(|batch| !batch.blended && batch.casts_shadow);
        // An authored box is fixed in the world; without one the box refits to the
        // scene every frame. Skip scene_bounds entirely when no directional shadows cast.
        let (light_projection, light_projection_far) = if !(self.shadows && casters) {
            (Mat4::IDENTITY, Mat4::IDENTITY)
        } else if let Some(shadow) = &self.shadow_settings {
            if cascade_count == 2 {
                stability::authored_cascade_projections(
                    shadow,
                    self.light_direction,
                    self.effective_camera().target,
                    directional_size,
                )
            } else {
                (
                    stability::authored_projection(shadow, self.light_direction),
                    Mat4::IDENTITY,
                )
            }
        } else {
            let (min, max) = self.scene_bounds_iter(
                entities
                    .iter()
                    .filter(|e| !(exclude_view_textures && e.view_texture.is_some()))
                    .chain(mesh_particles),
            );
            let center = (min + max) * 0.5;
            let radius = ((max - min).length() * 0.5).max(2.);
            let light_eye = center + self.light_direction * (radius * 2. + 10.);
            let light_up = if self.light_direction.y.abs() > 0.98 {
                Vec3::Z
            } else {
                Vec3::Y
            };
            (
                Mat4::orthographic_rh(-radius, radius, -radius, radius, 0.1, radius * 4. + 20.)
                    * Mat4::look_at_rh(light_eye, center, light_up),
                Mat4::IDENTITY,
            )
        };
        self.ensure_shadow_targets(
            (self.shadows && casters).then_some((directional_w, directional_h)),
            self.local_shadow_faces > 0,
        );
        self.note_shadow_frame(
            self.shadow_settings.is_some(),
            directional_size,
            cascade_count,
        );
        self.light_count = light_count;
        let uniforms = Uniforms {
            lights_info: [
                light_count as f32,
                self.ibl_specular,
                self.presentation_time,
                self.shadow_settings.map_or(1.0, |s| s.pcf_radius),
            ],
            lights,
            local_projections: local_plan.projections,
            sky_zenith: [
                self.sky_settings.zenith_color[0],
                self.sky_settings.zenith_color[1],
                self.sky_settings.zenith_color[2],
                if self.sky_settings.enabled { 1.0 } else { 0.0 },
            ],
            sky_horizon: [
                self.sky_settings.horizon_color[0],
                self.sky_settings.horizon_color[1],
                self.sky_settings.horizon_color[2],
                self.fog_start_distance,
            ],
            sky_ground: [
                self.sky_settings.ground_color[0],
                self.sky_settings.ground_color[1],
                self.sky_settings.ground_color[2],
                self.fog_sun_scatter,
            ],
            light_projection_far: light_projection_far.to_cols_array_2d(),
            shadow_cascade: [
                cascade_count as f32,
                self.shadow_settings.map_or(0.1, |s| s.cascade_blend),
                1. / directional_w as f32,
                1. / directional_h as f32,
            ],
            env_fx: [
                self.hemisphere_ambient,
                self.specular_aa,
                self.contact_shadow,
                0.0,
            ],
            view_projection: self.view_projection.to_cols_array_2d(),
            light_projection: light_projection.to_cols_array_2d(),
            eye: self.effective_camera().eye().extend(1.).to_array(),
            light_direction: self
                .light_direction
                .extend(self.fog_height_falloff)
                .to_array(),
            light_color: self.light_color.extend(self.fog_base_height).to_array(),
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
        if self.shadows && casters && cascade_count == 2 {
            let (far_buffer, _) = self.far_shadow_uniforms.get_or_insert_with(|| {
                let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Directional far cascade camera"),
                    size: std::mem::size_of::<Uniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Directional far cascade binding"),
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
                (buffer, group)
            });
            let mut far_uniforms = uniforms;
            far_uniforms.light_projection = light_projection_far.to_cols_array_2d();
            self.queue
                .write_buffer(far_buffer, 0, bytemuck::bytes_of(&far_uniforms));
        }
        self.shadow_culled_draws = 0;
        self.shadow_culled_instances = 0;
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
                let mut culled_draws = 0u32;
                let mut culled_instances = 0u32;
                if cascade_count == 2 {
                    let tile = directional_size as f32;
                    // Cascade 0 (near high-density) in left atlas half.
                    pass.set_viewport(0., 0., tile, tile, 0., 1.);
                    pass.set_scissor_rect(0, 0, directional_size, directional_size);
                    pass.set_bind_group(0, &self.camera_group, &[]);
                    let (cd0, ci0) = self.draw_shadow_frustum_batches(
                        &mut pass,
                        batches,
                        instances,
                        &staging.containers.instance_world_bounds,
                        light_projection,
                        &mut state,
                    );
                    culled_draws = culled_draws.saturating_add(cd0);
                    culled_instances = culled_instances.saturating_add(ci0);
                    // Cascade 1 (far full-range) in right atlas half.
                    if let Some((_, far_group)) = &self.far_shadow_uniforms {
                        pass.set_viewport(tile, 0., tile, tile, 0., 1.);
                        pass.set_scissor_rect(
                            directional_size,
                            0,
                            directional_size,
                            directional_size,
                        );
                        pass.set_bind_group(0, far_group, &[]);
                        let (cd1, ci1) = self.draw_shadow_frustum_batches(
                            &mut pass,
                            batches,
                            instances,
                            &staging.containers.instance_world_bounds,
                            light_projection_far,
                            &mut state,
                        );
                        culled_draws = culled_draws.saturating_add(cd1);
                        culled_instances = culled_instances.saturating_add(ci1);
                    }
                } else {
                    pass.set_bind_group(0, &self.camera_group, &[]);
                    let (cd, ci) = self.draw_shadow_frustum_batches(
                        &mut pass,
                        batches,
                        instances,
                        &staging.containers.instance_world_bounds,
                        light_projection,
                        &mut state,
                    );
                    culled_draws = cd;
                    culled_instances = ci;
                }
                self.shadow_culled_draws = culled_draws;
                self.shadow_culled_instances = culled_instances;
                self.shadow_depth_dirty = true;
            } else {
                self.shadow_depth_dirty = false;
            }
        }
        self.local_shadow_culled_draws = 0;
        self.local_shadow_culled_instances = 0;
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
                let mut local_culled_draws = 0u32;
                let mut local_culled_instances = 0u32;
                let tile_u = self.shadow_size / local_shadows::ATLAS_COLUMNS;
                let size = tile_u as f32;
                for (index, (_, group)) in self
                    .local_shadow_uniforms
                    .iter()
                    .take(self.local_shadow_faces)
                    .enumerate()
                {
                    let tile_x = (index as u32 % local_shadows::ATLAS_COLUMNS) * tile_u;
                    let tile_y = (index as u32 / local_shadows::ATLAS_COLUMNS) * tile_u;
                    pass.set_viewport(tile_x as f32, tile_y as f32, size, size, 0., 1.);
                    pass.set_scissor_rect(tile_x, tile_y, tile_u, tile_u);
                    pass.set_bind_group(0, group, &[]);
                    let face_projection = Mat4::from_cols_array_2d(&local_plan.projections[index]);
                    let (cd, ci) = self.draw_shadow_frustum_batches(
                        &mut pass,
                        batches,
                        instances,
                        &staging.containers.instance_world_bounds,
                        face_projection,
                        &mut state,
                    );
                    local_culled_draws = local_culled_draws.saturating_add(cd);
                    local_culled_instances = local_culled_instances.saturating_add(ci);
                }
                self.local_shadow_culled_draws = local_culled_draws;
                self.local_shadow_culled_instances = local_culled_instances;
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
        let camera = self.effective_camera();
        let camera_frustum =
            (!camera.flat_2d).then(|| gpu_bounds::FrustumPlanes::new(self.view_projection));
        let opaque_order = &mut staging.containers.opaque_order;
        if camera_frustum.is_some() {
            order_opaque_batches_front_to_back(batches, camera.eye(), opaque_order);
        } else {
            opaque_order.clear();
            opaque_order.extend(
                batches
                    .iter()
                    .enumerate()
                    .filter_map(|(index, batch)| (!batch.blended).then_some(index)),
            );
        }
        let mut main_culled_draws = 0u32;
        let mut main_culled_instances = 0u32;
        let mut opaque_front_to_back_draws = 0u32;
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
            let _ = self.draw_camera_opaque_batches(
                &mut pass,
                &OpaquePassContext {
                    batches,
                    order: opaque_order,
                    instances,
                    instance_world_bounds: &staging.containers.instance_world_bounds,
                    frustum: camera_frustum.as_ref(),
                    mode: CameraOpaquePass::Outline {
                        normals: outlines.normals.is_some(),
                    },
                },
                &mut state,
            );
            self.draw_cutout_prepass(&mut pass, &cutout_batches, outlines.normals.is_some());
            self.outline_pass_count += 1;
        } else if (settings.ssao.enabled && settings.ssao.intensity > 0.)
            || target.effects.is_some()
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
            let _ = self.draw_camera_opaque_batches(
                &mut pass,
                &OpaquePassContext {
                    batches,
                    order: opaque_order,
                    instances,
                    instance_world_bounds: &staging.containers.instance_world_bounds,
                    frustum: camera_frustum.as_ref(),
                    mode: CameraOpaquePass::SoftDepth,
                },
                &mut state,
            );
        }
        if self.sky_settings.enabled {
            self.sky_pass.upload(
                &self.queue,
                &sky::SkyParams {
                    sky: &self.sky_settings,
                    light_direction: self.light_direction,
                    light_color: self.light_color,
                    fog_sun_scatter: self.fog_sun_scatter,
                    view_projection: self.view_projection,
                    eye: self.effective_camera().eye(),
                    time_seconds: self.presentation_time,
                },
            );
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
            if self.sky_settings.enabled {
                self.sky_pass.draw(&mut pass, self.active_accumulation);
            }
            // The editor grid is a background reference. Draw it first without depth writes so
            // opaque geometry covers it consistently, including low-precision WebGL depth paths.
            if grid_count > 0 {
                pass.set_pipeline(&self.scene_pipelines().grid);
                pass.set_bind_group(0, &self.camera_group, &[]);
                pass.set_vertex_buffer(0, self.line_buffer.slice(..));
                pass.draw(0..grid_count, 0..1);
            }
            if !opaque_order.is_empty() {
                pass.set_bind_group(0, &self.camera_group, &[]);
                pass.set_bind_group(1, &self.shadow_group, &[]);
                let mut state = BatchPassState::default();
                let (drawn, cd, ci) = self.draw_camera_opaque_batches(
                    &mut pass,
                    &OpaquePassContext {
                        batches,
                        order: opaque_order,
                        instances,
                        instance_world_bounds: &staging.containers.instance_world_bounds,
                        frustum: camera_frustum.as_ref(),
                        mode: CameraOpaquePass::Color,
                    },
                    &mut state,
                );
                if camera_frustum.is_some() {
                    opaque_front_to_back_draws = drawn;
                }
                main_culled_draws = main_culled_draws.saturating_add(cd);
                main_culled_instances = main_culled_instances.saturating_add(ci);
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
                        if let TransparentDraw::Mesh(index) = draw
                            && let Some(frustum) = camera_frustum.as_ref()
                            && let Some((bmin, bmax)) = batches[*index].world_bounds
                            && !frustum.intersects_aabb(bmin, bmax)
                        {
                            if phase == oit::Phase::Accumulation {
                                main_culled_draws = main_culled_draws.saturating_add(1);
                                main_culled_instances = main_culled_instances.saturating_add(
                                    batches[*index].end.saturating_sub(batches[*index].start),
                                );
                            }
                            continue;
                        }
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
                    if let TransparentDraw::Mesh(index) = draw
                        && let Some(frustum) = camera_frustum.as_ref()
                        && let Some((bmin, bmax)) = batches[*index].world_bounds
                        && !frustum.intersects_aabb(bmin, bmax)
                    {
                        main_culled_draws = main_culled_draws.saturating_add(1);
                        main_culled_instances = main_culled_instances.saturating_add(
                            batches[*index].end.saturating_sub(batches[*index].start),
                        );
                        continue;
                    }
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
                        pass.set_pipeline(
                            programs
                                .programs
                                .by_id(id)
                                .sprite_pipeline(self.active_hdr, batch.additive),
                        );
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
        self.main_culled_draws = main_culled_draws;
        self.main_culled_instances = main_culled_instances;
        self.opaque_front_to_back_draws = opaque_front_to_back_draws;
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
        let ssao_camera = (settings.ssao.enabled && settings.ssao.intensity > 0.).then(|| {
            tone::SsaoCamera::from_view(
                &self.effective_camera(),
                target.size,
                self.soft_depth_projection(target.size),
            )
        });
        self.post_pass_count += self.post_passes.tone.process(
            &self.queue,
            &mut encoder,
            &target.post,
            &tone::ToneParams {
                post: settings,
                exposure: self.exposure,
                hdr: self.active_hdr,
                time_seconds: self.presentation_time,
                grade: self.grade.as_ref(),
                ssao_camera,
            },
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_batch(bounds: Option<(Vec3, Vec3)>, blended: bool) -> Batch {
        Batch {
            static_instances: None,
            casts_shadow: true,
            world_bounds: bounds,
            skin: None,
            material: MaterialKey {
                textures: [TextureKey::White; 5],
                parameters: [0; 52],
                program: None,
                program_parameters: [0; 64],
                program_textures: [TextureKey::White; 4],
                program_data: [false; 4],
                environment_texture: TextureKey::White,
                lightmap_texture: TextureKey::White,
                environment_parameters: [0; 52],
                toon_parameters: [0; toon::PARAMETER_COUNT],
                toon_palette: TextureKey::White,
            },
            material_slot: 0,
            blended,
            cull_back: !blended,
            geometry: Geometry::Cube,
            start: 0,
            end: 1,
        }
    }

    #[test]
    fn wave29_order_opaque_batches_front_to_back_sorts_near_mid_far_ties_and_none() {
        let batches = [
            // 0: far (z in [-13, -11])
            test_batch(
                Some((Vec3::new(-1., -1., -13.), Vec3::new(1., 1., -11.))),
                false,
            ),
            // 1: unbounded (skinned / vertex-deformed -> None)
            test_batch(None, false),
            // 2: mid (z in [-9, -7])
            test_batch(
                Some((Vec3::new(-1., -1., -9.), Vec3::new(1., 1., -7.))),
                false,
            ),
            // 3: transparent (must be excluded from opaque order)
            test_batch(
                Some((Vec3::new(-1., -1., -2.), Vec3::new(1., 1., -1.))),
                true,
            ),
            // 4: near (z in [-5, -3])
            test_batch(
                Some((Vec3::new(-1., -1., -5.), Vec3::new(1., 1., -3.))),
                false,
            ),
            // 5: equal-distance tie with batch 2 (must preserve original index order: 2 before 5)
            test_batch(
                Some((Vec3::new(-1., -1., -9.), Vec3::new(1., 1., -7.))),
                false,
            ),
            // 6: non-finite bounds (sorted safely with None after finite bounds, preserving index order 1 before 6)
            test_batch(Some((Vec3::splat(f32::NAN), Vec3::ONE)), false),
        ];

        let mut out = Vec::with_capacity(8);
        let initial_ptr = out.as_ptr();
        order_opaque_batches_front_to_back(&batches, Vec3::ZERO, &mut out);
        assert_eq!(out, vec![4, 2, 5, 0, 1, 6]);
        assert_eq!(out.as_ptr(), initial_ptr, "scratch Vec must not reallocate");

        // Reversing camera side to z = -15 flips near/far order cleanly while preserving tie & None order.
        order_opaque_batches_front_to_back(&batches, Vec3::new(0., 0., -15.), &mut out);
        assert_eq!(out, vec![0, 2, 5, 4, 1, 6]);
        assert_eq!(out.as_ptr(), initial_ptr);
    }
}
