//! Static mesh residency selection; device observations never mutate simulation.
use super::*;

/// Deterministic distance-based LOD selection matching `gpu_cull.wgsl::select_lod`
/// and `engine_model::MeshLodDefinition::sample` for zero-transition multi-LOD instanced batches.
#[inline]
pub(super) fn select_lod_level(distance: f32, lod_count: usize, thresholds: [f32; 4]) -> usize {
    let mut lod = 0usize;
    if lod_count > 1 && distance >= thresholds[0] {
        lod = 1;
    }
    if lod_count > 2 && distance >= thresholds[1] {
        lod = 2;
    }
    if lod_count > 3 && distance >= thresholds[2] {
        lod = 3;
    }
    lod
}

impl SceneRenderer {
    pub(super) fn mesh_level_valid(&self, level: &engine_model::MeshLevel) -> bool {
        self.assets.get(&level.asset).is_some_and(|asset| {
            asset.skins.is_empty()
                && asset
                    .parts
                    .iter()
                    .all(|p| p.morph_targets.is_empty() && !p.features.blended())
                && level
                    .node_index
                    .is_none_or(|n| asset.parts.iter().any(|p| p.node == Some(n as usize)))
        })
    }
    pub(super) fn mesh_level_selection(&self, e: &RenderEntity) -> Vec<(RenderEntity, f32)> {
        self.mesh_level_selection_at(e, self.raster_observer_camera())
    }
    pub(super) fn mesh_level_selection_at(
        &self,
        e: &RenderEntity,
        camera: Camera,
    ) -> Vec<(RenderEntity, f32)> {
        let Some(lod) = &e.mesh_lod else {
            return vec![(e.clone(), 0.)];
        };
        if lod.validate().is_err() {
            return vec![(e.clone(), 0.)];
        }
        let distance = camera
            .eye()
            .distance(entity_matrix(e).transform_point3(Vec3::ZERO));
        let (wanted, blend) = lod.sample(distance);
        let selected = (wanted..lod.levels.len())
            .find(|&i| self.mesh_level_valid(&lod.levels[i]))
            .or_else(|| {
                (0..wanted)
                    .rev()
                    .find(|&i| self.mesh_level_valid(&lod.levels[i]))
            });
        let Some(selected) = selected else {
            return vec![(e.clone(), 0.)];
        };
        let make = |index: usize, fade: f32| {
            let mut entity = e.clone();
            entity.mesh_id = Some(lod.levels[index].asset.clone());
            entity.mesh_node = lod.levels[index].node_index;
            (entity, fade)
        };
        if selected == wanted
            && blend > 0.
            && lod
                .levels
                .get(wanted + 1)
                .is_some_and(|l| self.mesh_level_valid(l))
        {
            vec![make(wanted, blend), make(wanted + 1, -blend)]
        } else {
            vec![make(selected, 0.)]
        }
    }
    pub fn streaming_mesh_assets(&self, entities: &[RenderEntity]) -> String {
        let mut missing = BTreeSet::new();
        for e in entities.iter().filter(|e| e.active) {
            if let Some(lod) = &e.mesh_lod {
                if lod.validate().is_err() {
                    continue;
                }
                if e.instance_set.is_some() {
                    for level in &lod.levels {
                        if !self.assets.contains_key(&level.asset) {
                            missing.insert(level.asset.clone());
                        }
                    }
                    continue;
                }
                let (wanted, blend) = lod.sample(
                    self.raster_observer_camera()
                        .eye()
                        .distance(entity_matrix(e).transform_point3(Vec3::ZERO)),
                );
                for index in [Some(wanted), (blend > 0.).then_some(wanted + 1)]
                    .into_iter()
                    .flatten()
                {
                    if let Some(level) = lod.levels.get(index)
                        && !self.assets.contains_key(&level.asset)
                    {
                        missing.insert(level.asset.clone());
                    }
                }
            }
        }
        serde_json::json!(missing).to_string()
    }
    pub fn validate_streaming_meshes(&self, entities: &[RenderEntity]) -> Result<(), RenderError> {
        for e in entities {
            if let Some(lod) = &e.mesh_lod {
                lod.validate().map_err(error)?;
                if e.skin.is_some()
                    || e.morph_weights.is_some()
                    || e.material_features
                        .as_ref()
                        .is_some_and(|m| m.alpha_mode == engine_model::AlphaMode::Blend)
                {
                    return Err(error(
                        "Streamed mesh LOD requires opaque/masked static geometry",
                    ));
                }
                for level in &lod.levels {
                    if self.assets.contains_key(&level.asset) && !self.mesh_level_valid(level) {
                        return Err(error(
                            "Loaded mesh LOD level has skin/morph/blending or an absent node",
                        ));
                    }
                }
            }
        }
        Ok(())
    }
    pub(super) fn mesh_lod_references(&self, entities: &[RenderEntity]) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for e in entities {
            if let Some(id) = &e.mesh_id {
                ids.insert(id.clone());
            }
            if let Some(lod) = &e.mesh_lod {
                if lod.validate().is_err() {
                    continue;
                }
                if e.instance_set.is_some() {
                    for level in &lod.levels {
                        ids.insert(level.asset.clone());
                    }
                    continue;
                }
                let (wanted, blend) = lod.sample(
                    self.raster_observer_camera()
                        .eye()
                        .distance(entity_matrix(e).transform_point3(Vec3::ZERO)),
                );
                ids.insert(lod.levels[wanted].asset.clone());
                if blend > 0. {
                    ids.insert(lod.levels[wanted + 1].asset.clone());
                }
                for (selected, _) in self.mesh_level_selection(e) {
                    if let Some(id) = selected.mesh_id {
                        ids.insert(id);
                    }
                }
            }
        }
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_lod_level_matches_mesh_lod_definition_sample_for_all_tiers() {
        let make_def = |distances: &[f32]| engine_model::MeshLodDefinition {
            levels: distances
                .iter()
                .enumerate()
                .map(|(i, &min_distance)| engine_model::MeshLevel {
                    asset: format!("{i:064x}"),
                    node_index: Some(0),
                    min_distance,
                })
                .collect(),
            transition: 0.0,
        };
        for distances in [
            &[0.0, 20.0][..],
            &[0.0, 15.0, 45.0][..],
            &[0.0, 10.0, 30.0, 80.0][..],
        ] {
            let def = make_def(distances);
            def.validate().unwrap();
            let mut thresholds = [f32::MAX; 4];
            for (slot, &d) in thresholds.iter_mut().zip(distances.iter().skip(1)) {
                *slot = d;
            }
            for dist in [
                0.0_f32, 0.01, 9.999, 10.0, 10.001, 14.999, 15.0, 19.999, 20.0, 29.999, 30.0,
                44.999, 45.0, 79.999, 80.0, 80.001, 500.0,
            ] {
                let (expected, blend) = def.sample(dist);
                assert_eq!(blend, 0.0);
                assert_eq!(
                    select_lod_level(dist, distances.len(), thresholds),
                    expected,
                    "mismatch for distances={distances:?}, dist={dist}"
                );
            }
        }
    }
}
