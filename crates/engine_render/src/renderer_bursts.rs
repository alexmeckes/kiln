//! Bounded dynamic instancing sampled from an exact integer presentation clock.
use super::*;
use engine_model::instances::burst_transform;
impl SceneRenderer {
    pub(super) fn append_bursts(
        &mut self,
        entities: &[RenderEntity],
        environment: &environment::Frame<'_>,
        instances: &mut Vec<Instance>,
        instance_world_bounds: &mut Vec<(Vec3, Vec3)>,
        batches: &mut Vec<Batch>,
        materials: &mut MaterialInterner,
    ) -> Result<(), RenderError> {
        self.burst_receipts.clear();
        let mut scene_live = 0usize;
        for e in entities {
            let Some(source) = &e.instance_burst else {
                continue;
            };
            source.validate().map_err(error)?;
            let (mesh_id, asset) = self
                .assets
                .get_with_id(&source.mesh)
                .ok_or_else(|| error("Burst mesh is not admitted"))?;
            if !asset.skins.is_empty() || asset.parts.iter().any(|p| !p.morph_targets.is_empty()) {
                return Err(error(
                    "Analytic bursts require static unskinned geometry without morph targets",
                ));
            }
            if !asset
                .parts
                .iter()
                .any(|p| p.node == Some(source.mesh_node as usize))
            {
                return Err(error("Analytic burst mesh_node has no geometry"));
            }
            let mut transforms = Vec::with_capacity((source.max_live as usize).min(1024));
            let mut skipped = 0usize;
            for b in &source.bursts {
                let Some(age) = self.presentation_tick.checked_sub(b.start_tick) else {
                    continue;
                };
                for i in 0..((b.count as f32 * self.burst_scale).ceil() as u32) {
                    if let Some(t) =
                        burst_transform(b, &source.surface, i, age, self.presentation_fraction)
                    {
                        if transforms.len() >= source.max_live as usize {
                            skipped += 1;
                        } else {
                            transforms.push((t, b.palette_row));
                        }
                    }
                }
            }
            if e.active {
                scene_live += transforms.len();
            }
            if scene_live > 1024 {
                return Err(error("Scene exceeds 1024 live analytic instances"));
            }
            if e.active && self.geometry_visible(e) {
                let entity_mat = entity_matrix(e);
                let selected_env = environment.select(entity_mat.transform_point3(Vec3::ZERO));
                for (index, part) in asset
                    .parts
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.node == Some(source.mesh_node as usize))
                {
                    let (features, material, color, roughness, metallic) =
                        self.instance_part_material(e, mesh_id, part)?;
                    self.count_toon_row_clamp(e, part.material_name.as_deref());
                    if features.blended() {
                        return Err(error(
                            "Analytic bursts require opaque or cutout mesh materials",
                        ));
                    }
                    let mut material = self.attach_environment(material, e, selected_env)?;
                    let start = instances.len() as u32;
                    if f32::from_bits(material.parameters[10]) >= 1024. {
                        material.parameters[11] = (start as f32).to_bits();
                    }
                    instances.reserve(transforms.len());
                    for (t, row) in &transforms {
                        if t.scale <= 0. {
                            continue;
                        }
                        let model = entity_mat
                            * Mat4::from_scale_rotation_translation(
                                Vec3::splat(t.scale),
                                glam::Quat::from_array(t.rotation),
                                Vec3::from_array(t.position),
                            );
                        let mut instance = Instance::with_model(model, color, roughness, metallic);
                        instance.color[3] = features.opacity;
                        instance.material[3] += features.instance_flags();
                        instance.meta[0] = t.fade;
                        instance.meta[2] = f32::from(*row);
                        instances.push(instance);
                    }
                    let has_vertex_program = material.program.is_some_and(|id| {
                        self.programs
                            .borrow()
                            .programs
                            .by_id(id)
                            .source
                            .vertex
                            .is_some()
                    });
                    let end = instances.len() as u32;
                    let world_bounds = if has_vertex_program || start == end {
                        None
                    } else {
                        Some(view_pass::compute_batch_world_bounds(
                            part.local_bounds,
                            instances,
                            start as usize,
                            end as usize,
                            instance_world_bounds,
                        ))
                    };
                    let cull_back = view_pass::batch_cull_back(
                        &material,
                        &instances[start as usize..end as usize],
                    );
                    staging::push_bounded(
                        batches,
                        Batch {
                            static_instances: None,
                            static_buffer_id: 0,
                            static_bounds: None,
                            lod_chain: None,
                            casts_shadow: true,
                            is_dynamic: true,
                            world_bounds,
                            skin: None,
                            morph: None,
                            material: materials.share(&material),
                            material_slot: 0,
                            bindless_material_slot: None,
                            baked_bindless_slot: None,
                            has_splatmap: features.terrain_splatmap,
                            blended: false,
                            cull_back,
                            geometry: Geometry::Asset(mesh_id, index),
                            start,
                            end,
                        },
                    );
                }
            }
            self.burst_receipts.push(serde_json::json!({"entity":e.id,"live":transforms.len(),"skipped":skipped,"tick":self.presentation_tick,"fraction":self.presentation_fraction}));
        }
        Ok(())
    }
}

impl SceneRenderer {
    /// Conservative local envelope of every scheduled trajectory, including held
    /// landings and the sink interval. It does not depend on the float clock and
    /// remains valid before the first draw, across ticks and after device recovery.
    pub(super) fn burst_local_bounds(&self, e: &RenderEntity) -> Option<(Vec3, Vec3)> {
        use engine_model::instances::BurstSurface;
        let source = e.instance_burst.as_ref()?;
        let mesh = self.assets.get(&source.mesh)?;
        let radius = mesh
            .parts
            .iter()
            .filter(|p| p.node == Some(source.mesh_node as usize))
            .map(|p| p.local_bounds.0.abs().max(p.local_bounds.1.abs()).length())
            .fold(0f32, f32::max)
            + self.instance_vertex_radius(e);
        let (floor, ceiling) = match source.surface {
            BurstSurface::Plane { center } => (center[1], center[1]),
            BurstSurface::Dome { center, height, .. } => (center[1], center[1] + height),
        };
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for burst in &source.bursts {
            let origin = Vec3::from_array(burst.origin);
            let center = Vec3::from_array(burst.target.center);
            let target_lo = Vec3::new(
                center.x - burst.target.radius,
                floor,
                center.z - burst.target.radius,
            );
            let target_hi = Vec3::new(
                center.x + burst.target.radius,
                ceiling,
                center.z + burst.target.radius,
            );
            let lower = origin.min(target_lo) - Vec3::new(0.01, 1., 0.01) - Vec3::splat(radius);
            let upper =
                origin.max(target_hi) + Vec3::new(0.01, burst.apex, 0.01) + Vec3::splat(radius);
            lo = lo.min(lower);
            hi = hi.max(upper);
        }
        lo.is_finite().then_some((lo, hi))
    }
}
