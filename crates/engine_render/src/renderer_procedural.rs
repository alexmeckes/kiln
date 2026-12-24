//! Device caches derived from validated component-owned triangles.
use super::*;
use engine_core::procedural_geometry::*;
pub(super) fn sources(
    entities: &[RenderEntity],
) -> Result<BTreeMap<String, &engine_core::ProceduralMesh>, String> {
    let mut sources = BTreeMap::new();
    let mut counts = (0, 0, 0);
    for e in entities {
        let Some(source) = &e.procedural_mesh else {
            continue;
        };
        source.validate()?;
        if e.mesh_id.is_some()
            || e.terrain.is_some()
            || e.skin.is_some()
            || e.morph_weights.is_some()
            || e.sprite.is_some()
            || e.tilemap.is_some()
            || ["box", "sphere", "capsule", "cylinder", "ring"].contains(&e.kind.as_str())
        {
            return Err("Procedural mesh has competing geometry authority".into());
        }
        counts.0 += 1;
        counts.1 += source.vertices.len();
        counts.2 += source.indices.len();
        if counts.0 > MAX_PROCEDURAL_MESHES
            || counts.1 > MAX_PROCEDURAL_SCENE_VERTICES
            || counts.2 > MAX_PROCEDURAL_SCENE_INDICES
        {
            return Err("Procedural scene geometry budget exceeded".into());
        }
        sources.insert(source.content_hash()?, source.as_ref());
    }
    Ok(sources)
}
impl SceneRenderer {
    pub(super) fn prepare_procedural(
        &mut self,
        entities: &[RenderEntity],
    ) -> Result<(), RenderError> {
        let sources = sources(entities).map_err(error)?;
        // The complete source set is admitted before allocating or replacing caches.
        let pending: Vec<_> = sources
            .iter()
            .filter(|(key, _)| !self.procedural_meshes.contains_key(key))
            .map(|(key, source)| {
                let vertices = source
                    .vertices
                    .iter()
                    .map(|v| Vertex {
                        position: v.position,
                        normal: v.normal,
                        uv: v.uv,
                        uv1: [0.; 2],
                        tangent: [0.; 4],
                        joints: [0; 4],
                        color: DEFAULT_VERTEX_COLOR,
                        weights: [0.; 4],
                    })
                    .collect();
                (
                    key.clone(),
                    mesh(
                        &self.device,
                        vertices,
                        source.indices.clone(),
                        [1.; 3],
                        0.65,
                        0.,
                    ),
                )
            })
            .collect();
        let prev_len = self.procedural_meshes.len();
        self.procedural_meshes
            .retain(|key, _| sources.contains_key(key));
        let changed = self.procedural_meshes.len() != prev_len || !pending.is_empty();
        for (key, mesh) in pending {
            self.procedural_meshes.insert(key, mesh);
        }
        if changed {
            self.geometry_generation = self.geometry_generation.wrapping_add(1);
        }
        Ok(())
    }
}
