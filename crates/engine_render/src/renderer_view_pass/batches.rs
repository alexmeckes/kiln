//! Per-view batching, sorting, GPU staging uploads, and render-pass recording.
use super::super::*;

#[derive(Clone, Copy)]
pub(super) enum CameraOpaquePass {
    Color,
    SoftDepth,
    Outline { normals: bool },
}

pub(super) struct OpaquePassContext<'a> {
    pub(super) batches: &'a [Batch],
    /// Pre-culled visible opaque batches as `(batch_index, is_fully_inside_frustum)` in draw order.
    pub(super) visible: &'a [(usize, bool)],
    pub(super) instances: &'a [Instance],
    pub(super) instance_world_bounds: &'a [(Vec3, Vec3)],
    pub(super) frustum: Option<&'a gpu_bounds::FrustumPlanes>,
    pub(super) mode: CameraOpaquePass,
}

/// Returns true when every instance in an opaque batch is single-sided, non-cutout,
/// positive-determinant, and non-LOD-fading so hardware backface culling and early-Z apply.
pub(in crate::renderer) fn batch_cull_back(material: &MaterialKey, instances: &[Instance]) -> bool {
    material.parameters[4] == 0
        && instances
            .iter()
            .all(|inst| inst.material[3] == 0. && inst.normal[0][3] == 0.)
}

/// Compute a batch's conservative world AABB once per frame. For multi-instance
/// dynamic batches, populate `instance_world_bounds[start..end]` (parallelized
/// when `>= 1024` instances) so color, soft-depth, outline, and shadow passes
/// reuse precomputed per-instance world bounds without recomputing `transform_aabb`.
pub(in crate::renderer) fn compute_batch_world_bounds(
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
    if slice.len() >= 4_096 && crate::parallel::worker_count() > 1 {
        crate::parallel::for_each_chunk_mut(out, 1_024, |offset, chunk| {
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

/// Sort a pre-culled visible opaque batch list front-to-back by squared distance from `eye`
/// to each batch's nearest AABB point, preserving original batch index order on ties.
pub(in crate::renderer) fn order_visible_opaque_batches_front_to_back(
    batches: &[Batch],
    eye: Vec3,
    visible: &mut [(usize, bool)],
) {
    if visible.len() > 1 {
        visible.sort_unstable_by(|&(a, _), &(b, _)| {
            let da = batch_nearest_dist_sq(batches[a].world_bounds, eye);
            let db = batch_nearest_dist_sq(batches[b].world_bounds, eye);
            da.total_cmp(&db).then_with(|| a.cmp(&b))
        });
    }
}

/// Compute deterministic front-to-back indices over opaque (`!blended`) 3D batches,
/// ordered ascending by squared distance from `eye` to each batch's nearest AABB point.
/// Batches without finite `world_bounds` sort deterministically at `f32::INFINITY`,
/// and equal-distance ties always preserve original batch index order.
#[cfg(test)]
pub(in crate::renderer) fn order_opaque_batches_front_to_back(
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
    pub(in crate::renderer) fn quad_texture(
        &self,
        batch: &sprites::QuadBatch<'_>,
    ) -> &wgpu::BindGroup {
        match batch.texture {
            Some(id) if batch.linear => &self.textures.get(id).unwrap().sprite_linear,
            Some(id) => &self.textures.get(id).unwrap().sprite_nearest,
            None => &self.white_sprite,
        }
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

    /// Draw pre-culled visible opaque/cutout 3D batches for the camera color, soft-depth, or
    /// outline pass in `ctx.visible`, skipping AABB checks for batches already classified `Inside`
    /// by the batch BVH and using the per-batch instance BVH for intersecting dynamic batches.
    /// Returns `(drawn_batches, culled_draws, culled_instances)` for per-instance culling.
    pub(super) fn draw_camera_opaque_batches(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        ctx: &OpaquePassContext<'_>,
        state: &mut BatchPassState,
        visible_instances: &mut Vec<u32>,
    ) -> (u32, u32, u32) {
        let mut drawn_batches = 0u32;
        let mut culled_draws = 0u32;
        let mut culled_instances = 0u32;
        for &(batch_index, is_inside) in ctx.visible {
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
            if is_inside
                || batch.world_bounds.is_none()
                || batch.static_instances.is_some()
                || batch.end.saturating_sub(batch.start) <= 1
            {
                draw_range(pass, state, batch.start..batch.end);
                drawn_batches = drawn_batches.saturating_add(1);
                continue;
            }
            if self.scene_bvh.query_batch_instances(
                batch_index,
                frustum,
                ctx.instance_world_bounds,
                visible_instances,
            ) {
                let batch_len = batch.end.saturating_sub(batch.start);
                culled_instances = culled_instances
                    .saturating_add(batch_len.saturating_sub(visible_instances.len() as u32));
                if visible_instances.is_empty() {
                    culled_draws = culled_draws.saturating_add(1);
                } else {
                    let mut run_start = visible_instances[0];
                    let mut run_end = run_start + 1;
                    for &idx in &visible_instances[1..] {
                        if idx == run_end {
                            run_end += 1;
                        } else {
                            draw_range(pass, state, run_start..run_end);
                            run_start = idx;
                            run_end = idx + 1;
                        }
                    }
                    draw_range(pass, state, run_start..run_end);
                    drawn_batches = drawn_batches.saturating_add(1);
                }
            } else {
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
    /// (orthographic directional cascade or perspective local light face) using the cached
    /// batch & instance BVH. Returns `(culled_draws, culled_instances)`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_shadow_frustum_batches(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batches: &[Batch],
        instances: &[Instance],
        instance_world_bounds: &[(Vec3, Vec3)],
        projection: Mat4,
        state: &mut BatchPassState,
        visible_shadow: &mut Vec<(usize, bool)>,
        visible_instances: &mut Vec<u32>,
    ) -> (u32, u32) {
        let frustum = gpu_bounds::FrustumPlanes::new(projection);
        let (mut culled_draws, mut culled_instances) =
            self.scene_bvh
                .query_shadow_batches(&frustum, batches, visible_shadow);
        // Preserve canonical batch order for deterministic depth writes and minimal state switches.
        if visible_shadow.len() > 1 {
            visible_shadow.sort_unstable_by_key(|&(idx, _)| idx);
        }
        for &(batch_index, is_inside) in visible_shadow.iter() {
            let batch = &batches[batch_index];
            if is_inside
                || batch.world_bounds.is_none()
                || batch.static_instances.is_some()
                || batch.end.saturating_sub(batch.start) <= 1
            {
                self.draw_geometry_batch_stateful(pass, batch, true, state);
                continue;
            }
            if self.scene_bvh.query_batch_instances(
                batch_index,
                &frustum,
                instance_world_bounds,
                visible_instances,
            ) {
                let batch_len = batch.end.saturating_sub(batch.start);
                culled_instances = culled_instances
                    .saturating_add(batch_len.saturating_sub(visible_instances.len() as u32));
                if visible_instances.is_empty() {
                    culled_draws = culled_draws.saturating_add(1);
                } else {
                    let mut run_start = visible_instances[0];
                    let mut run_end = run_start + 1;
                    for &idx in &visible_instances[1..] {
                        if idx == run_end {
                            run_end += 1;
                        } else {
                            self.draw_geometry_batch_range_stateful(
                                pass,
                                batch,
                                true,
                                state,
                                run_start..run_end,
                            );
                            run_start = idx;
                            run_end = idx + 1;
                        }
                    }
                    self.draw_geometry_batch_range_stateful(
                        pass,
                        batch,
                        true,
                        state,
                        run_start..run_end,
                    );
                }
            } else {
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
    pub(super) fn geometry(&self, key: &Geometry) -> &Mesh {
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
    pub(super) fn upload_skin(&mut self, slot: usize, palette: &skin::Palette) {
        let matrices: [[[f32; 4]; 4]; engine_assets::MAX_JOINTS] =
            std::array::from_fn(|i| palette[i].to_cols_array_2d());
        let data: &[u8] = bytemuck::cast_slice(&matrices);
        if let Some(existing) = self.skin_pool.get_mut(slot) {
            if bytemuck::cast_slice::<_, u8>(&*existing.last_palette) != data {
                self.queue.write_buffer(&existing.buffer, 0, data);
                *existing.last_palette = matrices;
            }
        } else {
            self.skin_pool
                .push(skin_binding(&self.device, &self.skin_layout, palette));
        }
    }
    pub(super) fn upload_morph(&mut self, slot: usize, vertices: &[Vertex]) -> u32 {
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
    pub(super) fn cmp_geometry(&self, a: Geometry, b: Geometry) -> std::cmp::Ordering {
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
    pub(super) fn cmp_material_key(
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_trail_batch<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        chunk: &trails::Batch<'a>,
        material: &MaterialKey,
        material_slot: usize,
        soft: &wgpu::BindGroup,
        weighted: Option<oit::Phase>,
        state: &mut TransparentPassState<'a>,
    ) {
        let pipeline_key = TransparentPipelineKey::Trail {
            program: material.program,
            dimension: chunk.dimension,
            additive: chunk.additive,
        };
        if state.pipeline != Some(pipeline_key) {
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
                        (engine_features::TrailDimension::Billboard, true) => {
                            &effects.additive_trails
                        }
                    }
                });
            } else {
                let pipelines = self.scene_pipelines();
                pass.set_pipeline(if let Some(phase) = weighted {
                    self.oit.as_ref().unwrap().trails.get(phase)
                } else {
                    match (chunk.dimension, chunk.additive) {
                        (engine_features::TrailDimension::Xy, false) => &pipelines.trails_xy,
                        (engine_features::TrailDimension::Xy, true) => {
                            &pipelines.additive_trails_xy
                        }
                        (engine_features::TrailDimension::Billboard, false) => &pipelines.trails,
                        (engine_features::TrailDimension::Billboard, true) => {
                            &pipelines.additive_trails
                        }
                    }
                });
            }
            state.pipeline = Some(pipeline_key);
        }
        if !state.camera_bound {
            pass.set_bind_group(0, &self.camera_group, &[]);
            state.camera_bound = true;
        }
        let tex_key = TransparentGroup1::Texture {
            id: chunk.texture,
            linear: true,
        };
        if state.group1 != Some(tex_key) {
            let texture = chunk.texture.map_or(&self.white_sprite, |id| {
                &self.textures.get(id).unwrap().sprite_linear
            });
            pass.set_bind_group(1, texture, &[]);
            state.group1 = Some(tex_key);
        }
        if state.material_slot != Some(material_slot) {
            pass.set_bind_group(2, &self.materials.binding(material_slot).group, &[]);
            state.material_slot = Some(material_slot);
        }
        if !state.soft_bound {
            pass.set_bind_group(3, soft, &[]);
            state.soft_bound = true;
        }
        if state.vertex0 != Some(TransparentVertex0::Trails) {
            pass.set_vertex_buffer(0, self.trail_buffer.slice(..));
            state.vertex0 = Some(TransparentVertex0::Trails);
        }
        pass.draw(chunk.start..chunk.end, 0..1);
    }
    pub(super) fn draw_transparent_mesh_range<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batch: &Batch,
        range: std::ops::Range<u32>,
        weighted: Option<oit::Phase>,
        state: &mut TransparentPassState<'a>,
    ) {
        if range.is_empty() {
            return;
        }
        if state.pipeline != Some(TransparentPipelineKey::Mesh) {
            state.mesh_state = BatchPassState::default();
            state.pipeline = Some(TransparentPipelineKey::Mesh);
        }
        if !state.camera_bound {
            pass.set_bind_group(0, &self.camera_group, &[]);
            state.camera_bound = true;
        }
        if state.group1 != Some(TransparentGroup1::Shadow) {
            pass.set_bind_group(1, &self.shadow_group, &[]);
            state.group1 = Some(TransparentGroup1::Shadow);
        }
        self.draw_mesh_batch_range_stateful(
            pass,
            batch,
            false,
            weighted,
            &mut state.mesh_state,
            range,
        );
        state.material_slot = state.mesh_state.material_slot;
        state.soft_bound = false;
        state.vertex0 = Some(TransparentVertex0::Mesh);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_transparent<'a>(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        draw: &TransparentDraw<'a>,
        batches: &[Batch],
        material: &MaterialKey,
        material_slot: usize,
        soft: &wgpu::BindGroup,
        weighted: Option<oit::Phase>,
        state: &mut TransparentPassState<'a>,
    ) {
        match draw {
            TransparentDraw::Trail(batch) => {
                self.draw_trail_batch(pass, batch, material, material_slot, soft, weighted, state)
            }
            TransparentDraw::Mesh(index) => {
                if state.pipeline != Some(TransparentPipelineKey::Mesh) {
                    state.mesh_state = BatchPassState::default();
                    state.pipeline = Some(TransparentPipelineKey::Mesh);
                }
                if !state.camera_bound {
                    pass.set_bind_group(0, &self.camera_group, &[]);
                    state.camera_bound = true;
                }
                if state.group1 != Some(TransparentGroup1::Shadow) {
                    pass.set_bind_group(1, &self.shadow_group, &[]);
                    state.group1 = Some(TransparentGroup1::Shadow);
                }
                self.draw_mesh_batch_stateful(
                    pass,
                    &batches[*index],
                    false,
                    weighted,
                    &mut state.mesh_state,
                );
                state.material_slot = state.mesh_state.material_slot;
                state.soft_bound = false;
                state.vertex0 = Some(TransparentVertex0::Mesh);
            }
            TransparentDraw::Particles(batch) => {
                let pipeline_key = TransparentPipelineKey::Particles {
                    program: material.program,
                    additive: batch.additive,
                };
                if state.pipeline != Some(pipeline_key) {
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
                    } else {
                        pass.set_pipeline(if let Some(phase) = weighted {
                            self.oit.as_ref().unwrap().particles.get(phase)
                        } else if batch.additive {
                            &self.scene_pipelines().additive_particles
                        } else {
                            &self.scene_pipelines().particles
                        });
                    }
                    state.pipeline = Some(pipeline_key);
                }
                if !state.camera_bound {
                    pass.set_bind_group(0, &self.camera_group, &[]);
                    state.camera_bound = true;
                }
                let tex_key = TransparentGroup1::Texture {
                    id: batch.texture,
                    linear: batch.linear,
                };
                if state.group1 != Some(tex_key) {
                    pass.set_bind_group(1, self.quad_texture(batch), &[]);
                    state.group1 = Some(tex_key);
                }
                if state.material_slot != Some(material_slot) {
                    pass.set_bind_group(2, &self.materials.binding(material_slot).group, &[]);
                    state.material_slot = Some(material_slot);
                }
                if !state.soft_bound {
                    pass.set_bind_group(3, soft, &[]);
                    state.soft_bound = true;
                }
                if state.vertex0 != Some(TransparentVertex0::Particles) {
                    pass.set_vertex_buffer(0, self.particle_buffer.slice(..));
                    state.vertex0 = Some(TransparentVertex0::Particles);
                }
                pass.draw(0..6, batch.start..batch.end);
            }
        }
    }
}
