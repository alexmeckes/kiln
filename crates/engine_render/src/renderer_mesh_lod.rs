//! Static mesh residency selection; device observations never mutate simulation.
use super::*;
impl SceneRenderer {
    fn mesh_level_valid(&self, level: &engine_model::MeshLevel) -> bool {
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
