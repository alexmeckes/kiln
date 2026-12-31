//! Explicit instance populations retain immutable GPU buffers across frames.
use super::*;
use engine_model::instances::{InstanceShadows, InstanceTable};
use sha2::Digest;

pub(super) type PartMaterial = (material::Values, MaterialKey, [f32; 3], f32, f32);
type ResolvedLodChain = (BatchLodChain, (Vec3, Vec3));
type LodPartSpec = (Geometry, (Vec3, Vec3), PartMaterial);

pub(super) struct CachedPart {
    pub buffer: wgpu::Buffer,
    pub buffer_id: u64,
    pub bounds_buffer: Option<wgpu::Buffer>,
    pub geometry: Geometry,
    pub lod_chain: Option<BatchLodChain>,
    /// Retained CPU instances & world AABBs only for multi-LOD sets so WebGL2 / disabled-GPU-cull
    /// fallback routes instances into per-LOD direct batches without recomputing transforms.
    pub cpu_lod_instances: Option<Vec<Instance>>,
    pub cpu_lod_bounds: Option<Vec<(Vec3, Vec3)>>,
    pub cull_back: bool,
    pub has_splatmap: bool,
    pub baked_bindless_slot: Option<u32>,
}
pub(super) struct CachedSet {
    pub table: String,
    pub mesh: String,
    pub node: u32,
    pub local_bounds: (Vec3, Vec3),
    pub vertex_radius: f32,
    pub key: [u8; 32],
    pub geometry_generation: u64,
    pub parts: Vec<CachedPart>,
    /// World-space AABB across all instances (rebuilt whenever `entity_mat` changes via `key`).
    pub bounds: (Vec3, Vec3),
    pub bytes: usize,
}
fn update_str(h: &mut sha2::Sha256, s: &str) {
    h.update((s.len() as u64).to_le_bytes());
    h.update(s.as_bytes());
}
fn update_opt_str(h: &mut sha2::Sha256, s: Option<&str>) {
    match s {
        Some(v) => {
            h.update([1u8]);
            update_str(h, v);
        }
        None => h.update([0u8]),
    }
}
fn update_f32(h: &mut sha2::Sha256, v: f32) {
    h.update(v.to_bits().to_le_bytes());
}
fn update_json_value(h: &mut sha2::Sha256, v: &serde_json::Value) {
    match v {
        serde_json::Value::Null => h.update([0u8]),
        serde_json::Value::Bool(b) => h.update([1u8, u8::from(*b)]),
        serde_json::Value::Number(n) => {
            h.update([2u8]);
            if let Some(i) = n.as_i64() {
                h.update([0u8]);
                h.update(i.to_le_bytes());
            } else if let Some(u) = n.as_u64() {
                h.update([1u8]);
                h.update(u.to_le_bytes());
            } else if let Some(f) = n.as_f64() {
                h.update([2u8]);
                h.update(f.to_bits().to_le_bytes());
            }
        }
        serde_json::Value::String(s) => {
            h.update([3u8]);
            update_str(h, s);
        }
        serde_json::Value::Array(arr) => {
            h.update([4u8]);
            h.update((arr.len() as u64).to_le_bytes());
            for item in arr {
                update_json_value(h, item);
            }
        }
        serde_json::Value::Object(map) => {
            h.update([5u8]);
            h.update((map.len() as u64).to_le_bytes());
            for (k, val) in map {
                update_str(h, k);
                update_json_value(h, val);
            }
        }
    }
}
fn instance_buffer_key(
    e: &RenderEntity,
    set: &engine_model::instances::InstanceSet,
    entity_mat: Mat4,
) -> [u8; 32] {
    // Toon and outline settings live in material bindings, not these immutable transforms.
    // In particular palette row animation must not upload the static table again.
    // Visible range is deliberately excluded: prefix edits never rebuild GPU data.
    let mut h = sha2::Sha256::new();
    update_str(&mut h, &set.table);
    update_str(&mut h, &set.mesh);
    h.update(set.mesh_node.to_le_bytes());
    for v in entity_mat.to_cols_array() {
        update_f32(&mut h, v);
    }
    for v in e.color {
        update_f32(&mut h, v);
    }
    update_f32(&mut h, e.roughness);
    update_f32(&mut h, e.metallic);
    h.update([u8::from(e.material_override)]);
    update_opt_str(&mut h, e.color_texture.as_deref());
    match e.material_features.as_deref() {
        None => h.update([0u8]),
        Some(f) => {
            h.update([1u8]);
            h.update([match f.shading {
                engine_model::MaterialShading::Pbr => 0u8,
                engine_model::MaterialShading::Unlit => 1u8,
                engine_model::MaterialShading::Toon => 2u8,
            }]);
            update_f32(&mut h, f.opacity);
            h.update([match f.alpha_mode {
                engine_model::AlphaMode::Opaque => 0u8,
                engine_model::AlphaMode::Mask => 1u8,
                engine_model::AlphaMode::Blend => 2u8,
            }]);
            update_f32(&mut h, f.alpha_cutoff);
            update_opt_str(&mut h, f.normal_texture.as_deref());
            update_f32(&mut h, f.normal_scale);
            update_opt_str(&mut h, f.metallic_roughness_texture.as_deref());
            for v in f.emissive {
                update_f32(&mut h, v);
            }
            update_opt_str(&mut h, f.emissive_texture.as_deref());
            h.update([u8::from(f.double_sided), u8::from(f.use_vertex_color)]);
            update_opt_str(&mut h, f.occlusion_texture.as_deref());
            update_f32(&mut h, f.occlusion_strength);
            update_f32(&mut h, f.clearcoat);
            update_f32(&mut h, f.clearcoat_roughness);
            update_f32(&mut h, f.sheen);
            update_f32(&mut h, f.sheen_roughness);
            update_f32(&mut h, f.rim);
            update_f32(&mut h, f.translucency);
            update_f32(&mut h, f.transmission);
            update_f32(&mut h, f.ior);
            for t in f.texture_transforms.maps() {
                update_f32(&mut h, t.offset[0]);
                update_f32(&mut h, t.offset[1]);
                update_f32(&mut h, t.scale[0]);
                update_f32(&mut h, t.scale[1]);
                update_f32(&mut h, t.rotation);
                h.update(t.tex_coord.to_le_bytes());
            }
        }
    }
    match e.surface.as_deref() {
        None => h.update([0u8]),
        Some(s) => {
            h.update([1u8]);
            update_str(&mut h, &s.program);
            h.update((s.parameters.len() as u64).to_le_bytes());
            for (k, v) in &s.parameters {
                update_str(&mut h, k);
                update_json_value(&mut h, v);
            }
        }
    }
    h.update([match set.shadows {
        InstanceShadows::None => 0u8,
        InstanceShadows::Cast => 1u8,
        InstanceShadows::ReceiveOnly => 2u8,
    }]);
    match e.dither_fade {
        None => h.update([0u8]),
        Some(d) => {
            h.update([1u8]);
            update_f32(&mut h, d.fade);
        }
    }
    match e.mesh_lod.as_deref() {
        None => h.update([0u8]),
        Some(lod) => {
            h.update([1u8]);
            update_f32(&mut h, lod.transition);
            h.update((lod.levels.len() as u64).to_le_bytes());
            for lvl in &lod.levels {
                update_str(&mut h, &lvl.asset);
                match lvl.node_index {
                    None => h.update([0u8]),
                    Some(n) => {
                        h.update([1u8]);
                        h.update(n.to_le_bytes());
                    }
                }
                update_f32(&mut h, lvl.min_distance);
            }
        }
    }
    h.finalize().into()
}

impl SceneRenderer {
    pub fn import_instance_table(&mut self, id: &str, bytes: &[u8]) -> Result<String, RenderError> {
        if id != format!("{:x}", sha2::Sha256::digest(bytes)) {
            return Err(error("Instance table hash mismatch"));
        }
        if let Some(table) = self.instance_tables.get(id) {
            return Ok(serde_json::json!({"kind":"instance_table","count":table.records.len(),"bytes":bytes.len()}).to_string());
        }
        let table = InstanceTable::decode(bytes).map_err(error)?;
        let retained: usize = self
            .instance_tables
            .values()
            .map(|t| t.records.len() * 40 + 40)
            .sum();
        if retained + bytes.len() > 32 * 1024 * 1024
            || (self.instance_tables.len() >= 4096 && !self.instance_tables.contains_key(id))
        {
            return Err(error("Instance table cache exceeds 4096 tables or 32 MiB"));
        }
        let count = table.records.len();
        self.instance_tables.insert(id.into(), table);
        let prev_sets = self.instance_sets.len();
        self.instance_sets.retain(|_, set| set.table != id);
        if self.instance_sets.len() != prev_sets {
            self.instance_set_generation = self.instance_set_generation.wrapping_add(1);
            self.opaque_bundles.invalidate();
            if let Some(culler) = &mut self.gpu_cull {
                culler.invalidate_cached_dispatch();
            }
        }
        Ok(
            serde_json::json!({"kind":"instance_table","count":count,"bytes":bytes.len()})
                .to_string(),
        )
    }
    pub fn missing_instance_tables(&self, entities: &[RenderEntity]) -> String {
        let missing: BTreeSet<_> = entities
            .iter()
            .filter_map(|e| e.instance_set.as_ref())
            .map(|s| &s.table)
            .filter(|id| !self.instance_tables.contains_key(*id))
            .collect();
        serde_json::json!(missing).to_string()
    }
    pub(super) fn instance_part_material(
        &self,
        e: &RenderEntity,
        mesh_id: interner::MeshId,
        part: &Mesh,
    ) -> Result<PartMaterial, RenderError> {
        let result = if e.material_override {
            let (features, material) =
                self.authored_part_material(e, part.material_name.as_deref())?;
            (features, material, e.color, e.roughness, e.metallic)
        } else {
            let textures = [
                part.color_texture,
                part.normal_texture,
                part.metallic_roughness_texture,
                part.emissive_texture,
                part.occlusion_texture,
            ]
            .map(|t| {
                t.map(|i| TextureKey::Embedded(mesh_id, i as u32))
                    .unwrap_or(TextureKey::White)
            });
            let parameters = part.features.parameters(textures[1] != TextureKey::White);
            (
                part.features,
                self.attach_surface(MaterialKey::new(textures, parameters), e.surface.as_deref())?,
                part.color,
                part.roughness,
                part.metallic,
            )
        };
        for (map, transform) in result.1.textures.iter().zip(result.0.transforms) {
            if *map != TextureKey::White
                && !(if transform.tex_coord == 0 {
                    part.has_uv
                } else {
                    part.has_uv1
                })
            {
                return Err(error(
                    "Instance primitive is missing a mapped material UV set",
                ));
            }
        }
        if e.lightmap.as_ref().is_some_and(|map| {
            !(if map.transform.tex_coord == 0 {
                part.has_uv
            } else {
                part.has_uv1
            })
        }) || (e.view_texture.is_some()
            && !(if result.0.transforms[0].tex_coord == 0 {
                part.has_uv
            } else {
                part.has_uv1
            }))
        {
            return Err(error(
                "Instance primitive is missing a lightmap/view texture UV set",
            ));
        }
        Ok(result)
    }

    /// Resolve an optional multi-LOD chain (`2..=4` resident static meshes with `transition == 0.0`)
    /// attached to an `InstanceSet` entity via `engine.mesh_lod@1`.
    fn resolve_instance_set_lod_chains(
        &self,
        e: &RenderEntity,
        set: &engine_model::instances::InstanceSet,
        base_part_count: usize,
    ) -> Result<Option<Vec<ResolvedLodChain>>, RenderError> {
        let Some(lod) = e.mesh_lod.as_deref() else {
            return Ok(None);
        };
        if lod.validate().is_err() || lod.transition != 0.0 || lod.levels.len() < 2 {
            return Ok(None);
        }
        let lod_count = lod.levels.len().min(MAX_BATCH_LODS);
        let mut level_parts: Vec<Vec<LodPartSpec>> = Vec::with_capacity(lod_count);
        for level in lod.levels.iter().take(lod_count) {
            if !self.mesh_level_valid(level) {
                return Ok(None);
            }
            let Some((lvl_mesh_id, lvl_asset)) = self.assets.get_with_id(&level.asset) else {
                return Ok(None);
            };
            let target_node = level.node_index.unwrap_or(set.mesh_node) as usize;
            let mut parts = Vec::with_capacity(base_part_count);
            for (part_idx, part) in lvl_asset
                .parts
                .iter()
                .enumerate()
                .filter(|(_, p)| p.node == Some(target_node))
            {
                if part.source_world != Mat4::IDENTITY {
                    return Ok(None);
                }
                let pm = self.instance_part_material(e, lvl_mesh_id, part)?;
                if pm.0.blended() {
                    return Ok(None);
                }
                parts.push((
                    Geometry::Asset(lvl_mesh_id, part_idx),
                    part.local_bounds,
                    pm,
                ));
            }
            if parts.len() != base_part_count {
                return Ok(None);
            }
            level_parts.push(parts);
        }
        let mut thresholds = [f32::MAX; MAX_BATCH_LODS];
        for (slot, level) in thresholds.iter_mut().zip(lod.levels.iter().skip(1)) {
            *slot = level.min_distance;
        }
        let mut chains = Vec::with_capacity(base_part_count);
        for part_i in 0..base_part_count {
            let base_mat = &level_parts[0][part_i].2;
            let mut geometries = [level_parts[0][part_i].0; MAX_BATCH_LODS];
            let mut union_min = level_parts[0][part_i].1.0;
            let mut union_max = level_parts[0][part_i].1.1;
            for (lvl_idx, lvl) in level_parts.iter().enumerate() {
                let (geom, (lmin, lmax), pm) = &lvl[part_i];
                if !e.material_override
                    && (pm.1 != base_mat.1
                        || pm.2 != base_mat.2
                        || pm.3 != base_mat.3
                        || pm.4 != base_mat.4)
                {
                    return Ok(None);
                }
                geometries[lvl_idx] = *geom;
                union_min = union_min.min(*lmin);
                union_max = union_max.max(*lmax);
            }
            chains.push((
                BatchLodChain {
                    count: lod_count as u8,
                    geometries,
                    thresholds,
                },
                (union_min, union_max),
            ));
        }
        Ok(Some(chains))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn append_instance_sets(
        &mut self,
        entities: &[RenderEntity],
        environment: &environment::Frame<'_>,
        instances: &mut Vec<Instance>,
        instance_world_bounds: &mut Vec<(Vec3, Vec3)>,
        batches: &mut Vec<Batch>,
        lod_bucket_indices: &mut [Vec<usize>; MAX_BATCH_LODS],
        materials: &mut MaterialInterner,
    ) -> Result<usize, RenderError> {
        if !self.instance_sets.is_empty() {
            let prev_len = self.instance_sets.len();
            self.instance_sets.retain(|id, _| {
                entities
                    .iter()
                    .any(|e| &e.id == id && e.instance_set.is_some())
            });
            if self.instance_sets.len() != prev_len {
                self.instance_set_generation = self.instance_set_generation.wrapping_add(1);
            }
        }
        let mut total = 0usize;
        let mut sets = 0;
        let cam = self.effective_camera();
        let cam_eye = cam.eye();
        let mut clip_frustum: Option<gpu_bounds::FrustumPlanes> = None;
        let mut receipt_count = 0usize;
        for e in entities {
            let Some(set) = &e.instance_set else {
                continue;
            };
            set.validate().map_err(error)?;
            // The fade lane is baked into the immutable records (and the buffer key).
            let fade = match stability::lane(e) {
                stability::Lane::Unset => 0.,
                stability::Lane::Value(lane) => lane,
                stability::Lane::Skip => continue,
            };
            sets += 1;
            if sets > 32 {
                return Err(error("At most 32 instance sets per scene"));
            }
            let table_len = self
                .instance_tables
                .get(&set.table)
                .ok_or_else(|| error("Instance table is not admitted"))?
                .records
                .len();
            total = total
                .checked_add(table_len)
                .ok_or_else(|| error("Instance count overflow"))?;
            if total > engine_model::instances::MAX_INSTANCES {
                return Err(error("Instance scene exceeds 65536 table instances"));
            }
            let end = set.visible[0]
                .checked_add(set.visible[1])
                .ok_or_else(|| error("Invalid visible range"))?;
            if end as usize > table_len {
                return Err(error("Visible instance range exceeds table count"));
            }
            let (mesh_id, asset) = self
                .assets
                .get_with_id(&set.mesh)
                .ok_or_else(|| error("Instance set mesh is not admitted"))?;
            if !asset.skins.is_empty() || asset.parts.iter().any(|p| !p.morph_targets.is_empty()) {
                return Err(error(
                    "Instance sets require static unskinned geometry without morph targets",
                ));
            }
            let part_count = asset
                .parts
                .iter()
                .filter(|p| p.node == Some(set.mesh_node as usize))
                .count();
            if part_count == 0 {
                return Err(error("Instance set mesh_node has no geometry"));
            }
            let entity_mat = entity_matrix(e);
            let key = instance_buffer_key(e, set, entity_mat);
            let needs_rebuild = self
                .instance_sets
                .get(&e.id)
                .is_none_or(|c| c.key != key || c.geometry_generation != self.geometry_generation);
            if needs_rebuild {
                let lod_chains = self.resolve_instance_set_lod_chains(e, set, part_count)?;
                let bytes = part_count
                    .checked_mul(table_len)
                    .and_then(|n| n.checked_mul(std::mem::size_of::<Instance>()))
                    .ok_or_else(|| error("Instance buffer size overflow"))?;
                let retained: usize = self
                    .instance_sets
                    .iter()
                    .filter(|(id, _)| *id != &e.id)
                    .map(|(_, c)| c.bytes)
                    .sum();
                if retained + bytes > 64 * 1024 * 1024 {
                    return Err(error("Explicit instance buffers exceed 64 MiB"));
                }
                let part_indices: Vec<usize> = asset
                    .parts
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.node == Some(set.mesh_node as usize))
                    .map(|(idx, _)| idx)
                    .collect();
                let mut cached = Vec::with_capacity(part_count);
                let radius = self.instance_vertex_radius(e);
                let radius_vec = Vec3::splat(radius);
                let mut local_lo = Vec3::splat(f32::INFINITY);
                let mut local_hi = Vec3::splat(f32::NEG_INFINITY);
                let mut lo = Vec3::splat(f32::INFINITY);
                let mut hi = Vec3::splat(f32::NEG_INFINITY);
                let mut data = Vec::with_capacity(table_len);
                let has_lod_chains = lod_chains.is_some();
                let selected_env_for_bake =
                    environment.select(entity_mat.transform_point3(Vec3::ZERO));
                let mut aabbs = Vec::new();
                let mut cpu_bounds_buf = if has_lod_chains {
                    Vec::with_capacity(table_len)
                } else {
                    Vec::new()
                };
                for (part_ordinal, index) in part_indices.into_iter().enumerate() {
                    let (features, material, color, roughness, metallic, local_bounds, is_mega) = {
                        let part = &self.assets.by_id(mesh_id).parts[index];
                        let (features, material, color, roughness, metallic) =
                            self.instance_part_material(e, mesh_id, part)?;
                        (
                            features,
                            material,
                            color,
                            roughness,
                            metallic,
                            part.local_bounds,
                            part.mega_alloc.is_some(),
                        )
                    };
                    if features.blended() {
                        return Err(error(
                            "Instance sets require opaque or cutout mesh materials",
                        ));
                    }
                    let build_gpu_bounds = self.gpu_cull.is_some()
                        && (is_mega
                            || table_len >= gpu_cull::GPU_CULL_MIN_BATCH_INSTANCES as usize);
                    if build_gpu_bounds {
                        aabbs.reserve(table_len.saturating_sub(aabbs.capacity()));
                    }
                    let attached_for_bake =
                        self.attach_environment(material, e, selected_env_for_bake)?;
                    let baked_bindless_slot =
                        if !features.terrain_splatmap && attached_for_bake.parameters[9] == 0 {
                            self.prepare_bindless_material_textures(&attached_for_bake);
                            if self.is_material_bindless_eligible(&attached_for_bake) {
                                let entry = self.build_gpu_material_entry(&attached_for_bake);
                                self.material_table.intern(entry)
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                    let (part_lod_chain, (base_lmin, base_lmax)) =
                        lod_chains.as_ref().map_or((None, local_bounds), |chains| {
                            let (chain, union_bounds) = chains[part_ordinal];
                            (Some(chain), union_bounds)
                        });
                    let part_corners = corners(base_lmin - radius_vec, base_lmax + radius_vec);
                    data.clear();
                    aabbs.clear();
                    cpu_bounds_buf.clear();
                    let table = &self.instance_tables[&set.table];
                    for record in &table.records {
                        let local = Mat4::from_scale_rotation_translation(
                            Vec3::splat(record.scale),
                            glam::Quat::from_array(record.rotation),
                            Vec3::from_array(record.position),
                        );
                        let model = entity_mat * local;
                        let mut inst_lo = Vec3::splat(f32::INFINITY);
                        let mut inst_hi = Vec3::splat(f32::NEG_INFINITY);
                        for p in part_corners {
                            let local_p = local.transform_point3(p);
                            local_lo = local_lo.min(local_p);
                            local_hi = local_hi.max(local_p);
                            let p = model.transform_point3(p);
                            lo = lo.min(p);
                            hi = hi.max(p);
                            if build_gpu_bounds || has_lod_chains {
                                inst_lo = inst_lo.min(p);
                                inst_hi = inst_hi.max(p);
                            }
                        }
                        if build_gpu_bounds {
                            aabbs.push(gpu_cull::GpuAabb::from_bounds(inst_lo, inst_hi));
                        }
                        if has_lod_chains {
                            cpu_bounds_buf.push((inst_lo, inst_hi));
                        }
                        let mut value = Instance::with_model(model, color, roughness, metallic);
                        value.color[3] = features.opacity;
                        value.meta[0] = fade;
                        value.material[3] += features.instance_flags();
                        value.meta[1] = if set.shadows == InstanceShadows::None {
                            1.
                        } else {
                            0.
                        };
                        value.meta[2] = baked_bindless_slot
                            .map_or(record.palette_row as f32, |slot| slot as f32);
                        data.push(value);
                    }
                    let cull_back = view_pass::batch_cull_back(&material, &data);
                    let usage = if build_gpu_bounds {
                        wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE
                    } else {
                        wgpu::BufferUsages::VERTEX
                    };
                    let buffer =
                        self.device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Immutable explicit instance table"),
                                contents: bytemuck::cast_slice(&data),
                                usage,
                            });
                    let bounds_buffer = build_gpu_bounds.then(|| {
                        self.device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Immutable explicit instance world AABBs"),
                                contents: bytemuck::cast_slice(&aabbs),
                                usage: wgpu::BufferUsages::STORAGE,
                            })
                    });
                    let (cpu_lod_instances, cpu_lod_bounds) = if part_lod_chain.is_some() {
                        (Some(data.clone()), Some(cpu_bounds_buf.clone()))
                    } else {
                        (None, None)
                    };
                    self.next_static_buffer_id = self.next_static_buffer_id.wrapping_add(1).max(1);
                    cached.push(CachedPart {
                        buffer,
                        buffer_id: self.next_static_buffer_id,
                        bounds_buffer,
                        geometry: part_lod_chain
                            .map_or(Geometry::Asset(mesh_id, index), |c| c.geometries[0]),
                        lod_chain: part_lod_chain,
                        cpu_lod_instances,
                        cpu_lod_bounds,
                        cull_back,
                        has_splatmap: features.terrain_splatmap,
                        baked_bindless_slot,
                    });
                }
                self.instance_set_uploads += 1;
                self.instance_set_generation = self.instance_set_generation.wrapping_add(1);
                self.instance_sets.insert(
                    e.id.clone(),
                    CachedSet {
                        table: set.table.clone(),
                        mesh: set.mesh.clone(),
                        node: set.mesh_node,
                        local_bounds: (local_lo, local_hi),
                        vertex_radius: radius,
                        key,
                        geometry_generation: self.geometry_generation,
                        parts: cached,
                        bounds: (lo, hi),
                        bytes,
                    },
                );
            }
            let cached = &self.instance_sets[&e.id];
            let frustum = clip_frustum
                .get_or_insert_with(|| gpu_bounds::FrustumPlanes::new(cam.matrix(self.aspect())));
            let culled = frustum.classify_aabb(cached.bounds.0, cached.bounds.1)
                == gpu_bounds::FrustumContainment::Outside;
            // Retain off-camera shadow casters; the shadow camera may still see them.
            if e.active
                && self.geometry_visible(e)
                && set.visible[1] > 0
                && (!culled || set.shadows == InstanceShadows::Cast)
            {
                let selected_env = environment.select(entity_mat.transform_point3(Vec3::ZERO));
                let gpu_lod_enabled = self.gpu_cull.as_ref().is_some_and(|c| c.enabled);
                for part in &cached.parts {
                    let Geometry::Asset(part_mesh_id, index) = &part.geometry else {
                        unreachable!()
                    };
                    let part_asset = self.assets.by_id(*part_mesh_id);
                    // Revalidate live references even on a transform-buffer cache hit.
                    let (_, material, _, _, _) =
                        self.instance_part_material(e, *part_mesh_id, &part_asset.parts[*index])?;
                    self.count_toon_row_clamp(e, part_asset.parts[*index].material_name.as_deref());
                    let has_vertex_program = material.program.is_some_and(|id| {
                        self.programs
                            .borrow()
                            .programs
                            .by_id(id)
                            .source
                            .vertex
                            .is_some()
                    });
                    // `cached.bounds` is already in world space (`model = entity_mat * local`);
                    // do not transform it by `entity_mat` a second time.
                    let world_bounds = (!has_vertex_program).then_some(cached.bounds);
                    let attached_material = self.attach_environment(material, e, selected_env)?;
                    let cull_back = part.cull_back && attached_material.parameters[4] == 0;
                    let material = materials.share(&attached_material);
                    if let Some(chain) = part.lod_chain {
                        let can_gpu_lod = gpu_lod_enabled
                            && set.visible[1] >= gpu_cull::GPU_CULL_MIN_BATCH_INSTANCES
                            && world_bounds.is_some()
                            && part.bounds_buffer.is_some();
                        if can_gpu_lod {
                            staging::push_bounded(
                                batches,
                                Batch {
                                    skin: None,
                                    morph: None,
                                    material: Arc::clone(&material),
                                    material_slot: 0,
                                    bindless_material_slot: None,
                                    baked_bindless_slot: part.baked_bindless_slot,
                                    has_splatmap: part.has_splatmap,
                                    blended: false,
                                    cull_back,
                                    geometry: chain.geometries[0],
                                    start: set.visible[0],
                                    end,
                                    static_instances: Some(part.buffer.clone()),
                                    static_buffer_id: part.buffer_id,
                                    static_bounds: part.bounds_buffer.clone(),
                                    lod_chain: Some(chain),
                                    casts_shadow: set.shadows == InstanceShadows::Cast,
                                    is_dynamic: false,
                                    world_bounds,
                                },
                            );
                        } else if let (Some(cpu_insts), Some(cpu_bnds)) = (
                            part.cpu_lod_instances.as_deref(),
                            part.cpu_lod_bounds.as_deref(),
                        ) {
                            // Deterministic CPU distance-based Mesh LOD fallback (WebGL2 or GPU cull disabled).
                            let lod_count = chain.count as usize;
                            for bucket in lod_bucket_indices.iter_mut().take(lod_count) {
                                bucket.clear();
                            }
                            let vis_start = set.visible[0] as usize;
                            let vis_end = end as usize;
                            for (local_i, inst) in cpu_insts[vis_start..vis_end].iter().enumerate()
                            {
                                let origin = inst.translation();
                                let dist = cam_eye.distance(origin);
                                let lod =
                                    mesh_lod::select_lod_level(dist, lod_count, chain.thresholds);
                                lod_bucket_indices[lod].push(vis_start + local_i);
                            }
                            for (lod, bucket) in
                                lod_bucket_indices.iter().take(lod_count).enumerate()
                            {
                                if bucket.is_empty() {
                                    continue;
                                }
                                let dst_start = instances.len() as u32;
                                if instance_world_bounds.len() < dst_start as usize {
                                    instance_world_bounds
                                        .resize(dst_start as usize, (Vec3::ZERO, Vec3::ZERO));
                                }
                                instances.reserve(bucket.len());
                                instance_world_bounds.reserve(bucket.len());
                                let mut bmin = Vec3::splat(f32::INFINITY);
                                let mut bmax = Vec3::splat(f32::NEG_INFINITY);
                                for &idx in bucket {
                                    instances.push(cpu_insts[idx]);
                                    let (imin, imax) = cpu_bnds[idx];
                                    instance_world_bounds.push((imin, imax));
                                    bmin = bmin.min(imin);
                                    bmax = bmax.max(imax);
                                }
                                let dst_end = instances.len() as u32;
                                staging::push_bounded(
                                    batches,
                                    Batch {
                                        skin: None,
                                        morph: None,
                                        material: Arc::clone(&material),
                                        material_slot: 0,
                                        bindless_material_slot: None,
                                        baked_bindless_slot: None,
                                        has_splatmap: part.has_splatmap,
                                        blended: false,
                                        cull_back,
                                        geometry: chain.geometries[lod],
                                        start: dst_start,
                                        end: dst_end,
                                        static_instances: None,
                                        static_buffer_id: 0,
                                        static_bounds: None,
                                        lod_chain: None,
                                        casts_shadow: set.shadows == InstanceShadows::Cast,
                                        is_dynamic: true,
                                        world_bounds: (!has_vertex_program).then_some((bmin, bmax)),
                                    },
                                );
                            }
                        }
                    } else {
                        staging::push_bounded(
                            batches,
                            Batch {
                                skin: None,
                                morph: None,
                                material: Arc::clone(&material),
                                material_slot: 0,
                                bindless_material_slot: None,
                                baked_bindless_slot: part.baked_bindless_slot,
                                has_splatmap: part.has_splatmap,
                                blended: false,
                                cull_back,
                                geometry: part.geometry,
                                start: set.visible[0],
                                end,
                                static_instances: Some(part.buffer.clone()),
                                static_buffer_id: part.buffer_id,
                                static_bounds: part.bounds_buffer.clone(),
                                lod_chain: None,
                                casts_shadow: set.shadows == InstanceShadows::Cast,
                                is_dynamic: false,
                                world_bounds,
                            },
                        );
                    }
                }
            }
            if let Some(slot) = self.instance_set_receipts.get_mut(receipt_count) {
                if slot.entity != e.id {
                    slot.entity.clear();
                    slot.entity.push_str(&e.id);
                }
                slot.table_count = table_len;
                slot.visible = set.visible;
                slot.parts = cached.parts.len();
                slot.static_buffer_bytes = cached.bytes;
                slot.culled = culled;
            } else {
                self.instance_set_receipts.push(InstanceSetReceipt {
                    entity: e.id.clone(),
                    table_count: table_len,
                    visible: set.visible,
                    parts: cached.parts.len(),
                    static_buffer_bytes: cached.bytes,
                    culled,
                });
            }
            receipt_count += 1;
        }
        self.instance_set_receipts.truncate(receipt_count);
        Ok(batches
            .iter()
            .filter(|b| b.static_instances.is_some())
            .map(|b| (b.end - b.start) as usize)
            .sum())
    }
}

impl SceneRenderer {
    pub(super) fn pick_instance_geometry(
        &self,
        e: &RenderEntity,
        origin: Vec3,
        direction: Vec3,
    ) -> Option<f32> {
        let entity_mat = entity_matrix(e);
        let mut best = f32::INFINITY;
        let mut test = |asset: &Asset, node: u32, local: Mat4| {
            let model = entity_mat * local;
            let inverse = model.inverse();
            let o = inverse.transform_point3(origin);
            let d = inverse.transform_vector3(direction);
            for part in asset.parts.iter().filter(|p| p.node == Some(node as usize)) {
                if ray_bounds(o, d, part.local_bounds.0, part.local_bounds.1).is_none() {
                    continue;
                }
                for triangle in part.triangles.as_chunks::<3>().0 {
                    if let Some(t) = skin::ray_triangle(
                        o,
                        d,
                        Vec3::from_array(part.position(triangle[0] as usize)),
                        Vec3::from_array(part.position(triangle[1] as usize)),
                        Vec3::from_array(part.position(triangle[2] as usize)),
                    ) {
                        best = best.min(t);
                    }
                }
            }
        };
        if let Some(set) = &e.instance_set {
            let table = self.instance_tables.get(&set.table)?;
            if let Some(asset) = self.assets.get(&set.mesh) {
                for record in table
                    .records
                    .iter()
                    .skip(set.visible[0] as usize)
                    .take(set.visible[1] as usize)
                {
                    test(
                        asset,
                        set.mesh_node,
                        Mat4::from_scale_rotation_translation(
                            Vec3::splat(record.scale),
                            glam::Quat::from_array(record.rotation),
                            Vec3::from_array(record.position),
                        ),
                    );
                }
            }
        }
        if let Some(source) = &e.instance_burst
            && let Some(asset) = self.assets.get(&source.mesh)
        {
            let mut live = 0;
            for burst in &source.bursts {
                let Some(age) = self.presentation_tick.checked_sub(burst.start_tick) else {
                    continue;
                };
                for i in 0..burst.count {
                    if let Some(t) = engine_model::instances::burst_transform(
                        burst,
                        &source.surface,
                        i,
                        age,
                        self.presentation_fraction,
                    ) {
                        if live >= source.max_live {
                            break;
                        }
                        live += 1;
                        if t.scale > 0. {
                            test(
                                asset,
                                source.mesh_node,
                                Mat4::from_scale_rotation_translation(
                                    Vec3::splat(t.scale),
                                    glam::Quat::from_array(t.rotation),
                                    Vec3::from_array(t.position),
                                ),
                            );
                        }
                    }
                }
            }
        }
        best.is_finite().then_some(best)
    }
}

impl SceneRenderer {
    pub(super) fn instance_vertex_radius(&self, e: &RenderEntity) -> f32 {
        e.surface
            .as_ref()
            .and_then(|s| {
                self.programs
                    .borrow()
                    .programs
                    .get(&s.program)
                    .and_then(|p| p.source.vertex.as_ref().map(|v| v.max_displacement))
            })
            .unwrap_or(0.)
    }
    pub(super) fn instance_set_local_bounds(&self, e: &RenderEntity) -> Option<(Vec3, Vec3)> {
        let set = e.instance_set.as_ref()?;
        let radius = self.instance_vertex_radius(e);
        if let Some(cached) = self.instance_sets.get(&e.id).filter(|c| {
            c.table == set.table
                && c.mesh == set.mesh
                && c.node == set.mesh_node
                && c.vertex_radius == radius
        }) {
            return Some(cached.local_bounds);
        }
        let table = self.instance_tables.get(&set.table)?;
        let asset = self.assets.get(&set.mesh)?;
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for part in asset
            .parts
            .iter()
            .filter(|p| p.node == Some(set.mesh_node as usize))
        {
            for record in &table.records {
                let model = Mat4::from_scale_rotation_translation(
                    Vec3::splat(record.scale),
                    glam::Quat::from_array(record.rotation),
                    Vec3::from_array(record.position),
                );
                for point in corners(
                    part.local_bounds.0 - Vec3::splat(radius),
                    part.local_bounds.1 + Vec3::splat(radius),
                ) {
                    let p = model.transform_point3(point);
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
            }
        }
        lo.is_finite().then_some((lo, hi))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toon_row_and_palette_edits_preserve_static_buffer_key() {
        let mut entity: RenderEntity = serde_json::from_value(serde_json::json!({
            "id":"set", "label":"Set", "kind":"none", "translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"object","active":true,
            "material_override": true,
            "material_features": {"shading":"toon", "toon":{"thresholds":[0.,0.5],"palette":"a".repeat(64)}}
        })).unwrap();
        let set: engine_model::instances::InstanceSet = serde_json::from_value(serde_json::json!({"mesh":"b".repeat(64),"mesh_node":0,"table":"c".repeat(64),"visible":[0,10]})).unwrap();
        let mat = entity_matrix(&entity);
        let original = instance_buffer_key(&entity, &set, mat);
        let toon = entity
            .material_features
            .as_mut()
            .unwrap()
            .toon
            .as_mut()
            .unwrap();
        toon.row = 3;
        toon.row_offset = 7;
        toon.palette = Some("d".repeat(64));
        assert_eq!(original, instance_buffer_key(&entity, &set, mat));
        entity.material_features.as_mut().unwrap().outline = Some(engine_model::MaterialOutline {
            color: [1., 0., 1.],
            width: 4,
            ..Default::default()
        });
        assert_eq!(
            original,
            instance_buffer_key(&entity, &set, mat),
            "outline style changes do not upload the static table"
        );
        entity.material_features.as_mut().unwrap().opacity = 0.5;
        assert_ne!(
            original,
            instance_buffer_key(&entity, &set, mat),
            "instance alpha lives in the static vertex buffer"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn translated_instance_set_is_not_double_transformed_or_frustum_culled() {
        use engine_assets::moldpack::{PackAsset, PackMaterial, PackMesh, PackSubMesh};

        let Ok(mut renderer) = pollster::block_on(SceneRenderer::create_native_offscreen([64, 64]))
        else {
            return;
        };
        renderer.set_grid(false);
        renderer.set_gizmos(false);

        let mesh_id = format!("{:064x}", 0x2190_u64);
        let positions = vec![
            [-1.0, -1.0, -1.0],
            [1.0, -1.0, -1.0],
            [1.0, 1.0, -1.0],
            [-1.0, 1.0, -1.0],
            [-1.0, -1.0, 1.0],
            [1.0, -1.0, 1.0],
            [1.0, 1.0, 1.0],
            [-1.0, 1.0, 1.0],
        ];
        let indices = vec![
            0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6, 0, 4, 5, 0, 5, 1, 2, 6, 7, 2, 7, 3, 0, 3, 7, 0, 7,
            4, 1, 5, 6, 1, 6, 2,
        ];
        let vcount = positions.len();
        let icount = indices.len() as u32;
        let mesh_asset = PackAsset {
            name: "box_unit".into(),
            materials: vec![PackMaterial {
                name: Some("box_mat".into()),
                base_color: [0.9, 0.25, 0.2, 1.0],
                metallic: 0.0,
                roughness: 0.5,
                ..PackMaterial::default()
            }],
            textures: Vec::new(),
            lods: vec![PackMesh {
                name: "box_unit_mesh".into(),
                lod_level: 0,
                positions,
                normals: vec![[0.0, 1.0, 0.0]; vcount],
                uvs: vec![[0.0, 0.0]; vcount],
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; vcount],
                colors: Vec::new(),
                indices,
                submeshes: vec![PackSubMesh {
                    material_index: 0,
                    material_slot: 0,
                    index_offset: 0,
                    index_count: icount,
                }],
                bounds: ([-1.0, -1.0, -1.0], [1.0, 1.0, 1.0]),
                max_distance_error: 0.0,
                max_normal_error_deg: 0.0,
            }],
            colliders: Vec::new(),
            skin: None,
        };
        renderer
            .import_moldpack_asset(&mesh_id, &mesh_asset, 0, &[])
            .unwrap();

        let table = InstanceTable {
            min: [-1.5, 0.0, 0.0],
            max: [1.5, 0.0, 0.0],
            records: vec![
                engine_model::instances::InstanceRecord {
                    position: [-1.5, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: 1.0,
                    palette_row: 0,
                    reveal_key: 0,
                },
                engine_model::instances::InstanceRecord {
                    position: [1.5, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: 1.0,
                    palette_row: 0,
                    reveal_key: 0,
                },
            ],
        };
        let table_bytes = table.encode().unwrap();
        let table_hash = format!("{:x}", sha2::Sha256::digest(&table_bytes));
        renderer
            .import_instance_table(&table_hash, &table_bytes)
            .unwrap();

        let empty_scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "e2190000-0000-4000-8000-000000000000",
            "label": "Empty baseline",
            "entities": {
                "e2190000-0000-4000-8000-000000000099": {
                    "label": "Pipeline",
                    "parent": null,
                    "components": {
                        "engine.render_pipeline@1": {
                            "hdr": "off",
                            "environment": { "shadows": false },
                            "views": []
                        }
                    }
                }
            }
        }))
        .unwrap();
        let empty_engine = engine_core::EngineBuilder::new()
            .build(empty_scene, 1)
            .unwrap();
        let empty_entities = empty_engine.presentation_ref();

        let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "id": "e2190000-0000-4000-8000-000000000001",
            "label": "Translated instance set regression (#219)",
            "entities": {
                "e2190000-0000-4000-8000-000000000010": {
                    "label": "FarScatter",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [48.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.presentation@1": { "role": "decoration", "active": true },
                        "engine.material@1": {
                            "color": [0.95, 0.2, 0.2],
                            "roughness": 0.5,
                            "metallic": 0.0
                        },
                        "engine.instance_set@1": {
                            "table": table_hash,
                            "mesh": mesh_id,
                            "mesh_node": 0,
                            "visible": [0, 2],
                            "shadows": "none"
                        },
                        "engine.render_pipeline@1": {
                            "hdr": "off",
                            "environment": { "shadows": false },
                            "views": []
                        }
                    }
                }
            }
        }))
        .unwrap();
        let engine = engine_core::EngineBuilder::new().build(scene, 1).unwrap();
        let entities = engine.presentation_ref();
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities).unwrap()).unwrap();

        // Point camera directly at [48, 0, 0]. Before #219 fix, batch world_bounds were
        // double-transformed to ~[96, 0, 0] and main-camera frustum culling discarded the draw.
        renderer
            .set_camera(
                &serde_json::json!({
                    "projection": "perspective",
                    "target": [48.0, 0.0, 0.0],
                    "yaw": 0.0,
                    "pitch": 0.25,
                    "distance": 10.0,
                    "ortho_height": 10.0,
                    "fov_y": 0.85,
                    "near": 0.1,
                    "far": 80.0
                })
                .to_string(),
            )
            .unwrap();

        let env = environment::Frame::default();
        let mut instances = Vec::new();
        let mut instance_world_bounds = Vec::new();
        let mut batches = Vec::new();
        let mut lod_buckets: [Vec<usize>; MAX_BATCH_LODS] = Default::default();
        renderer
            .append_instance_sets(
                entities,
                &env,
                &mut instances,
                &mut instance_world_bounds,
                &mut batches,
                &mut lod_buckets,
                &mut MaterialInterner::default(),
            )
            .unwrap();
        assert_eq!(renderer.instance_set_receipts.len(), 1);
        assert!(
            !renderer.instance_set_receipts[0].culled,
            "translated instance set in front of camera must not be culled"
        );
        assert_eq!(batches.len(), 1);
        let (bmin, bmax) = batches[0].world_bounds.expect("world bounds present");
        let center_x = 0.5 * (bmin.x + bmax.x);
        assert!(
            (center_x - 48.0).abs() < 0.01,
            "world_bounds center_x should be ~48.0, not double-transformed to ~96.0 (got {center_x}, bounds=({bmin:?}, {bmax:?}))"
        );
        let frustum =
            gpu_bounds::FrustumPlanes::new(renderer.effective_camera().matrix(renderer.aspect()));
        assert_ne!(
            frustum.classify_aabb(bmin, bmax),
            gpu_bounds::FrustumContainment::Outside,
            "batch world_bounds must intersect camera frustum"
        );

        renderer.set_gpu_culling_enabled(false);
        renderer.draw_entities(empty_entities, &[]).unwrap();
        let empty_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        renderer.draw_entities(entities, &[]).unwrap();
        let visible_sha = renderer.capture_rgba().unwrap().pixel_sha256();
        assert_ne!(
            visible_sha, empty_sha,
            "translated instance set in front of camera must render visible pixels"
        );

        // Move camera so [48, 0, 0] is behind/outside the frustum; it must now be culled.
        renderer
            .set_camera(
                &serde_json::json!({
                    "projection": "perspective",
                    "target": [-48.0, 0.0, 0.0],
                    "yaw": 0.0,
                    "pitch": 0.25,
                    "distance": 10.0,
                    "ortho_height": 10.0,
                    "fov_y": 0.85,
                    "near": 0.1,
                    "far": 40.0
                })
                .to_string(),
            )
            .unwrap();
        let behind_frustum =
            gpu_bounds::FrustumPlanes::new(renderer.effective_camera().matrix(renderer.aspect()));
        assert_eq!(
            behind_frustum.classify_aabb(bmin, bmax),
            gpu_bounds::FrustumContainment::Outside,
            "translated instance set behind camera must be outside frustum"
        );
        renderer.draw_entities(entities, &[]).unwrap();
        assert_eq!(renderer.instance_set_receipts.len(), 1);
        assert!(
            renderer.instance_set_receipts[0].culled,
            "translated instance set behind camera must be marked culled"
        );
    }
}
