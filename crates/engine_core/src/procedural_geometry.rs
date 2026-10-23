//! Bounded component-owned triangle geometry. Simulation owns data; devices cache it.
use crate::{Component, EngineBuilder};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

pub const PROCEDURAL_MESH: &str = "engine.procedural_mesh@1";
pub const MAX_PROCEDURAL_VERTICES: usize = 65_536;
pub const MAX_PROCEDURAL_INDICES: usize = 196_608;
pub const MAX_PROCEDURAL_MESHES: usize = 128;
pub const MAX_PROCEDURAL_SCENE_VERTICES: usize = 262_144;
pub const MAX_PROCEDURAL_SCENE_INDICES: usize = 786_432;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProceduralVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProceduralMesh {
    pub vertices: Vec<ProceduralVertex>,
    pub indices: Vec<u32>,
}
impl ProceduralMesh {
    pub fn validate(&self) -> Result<(), String> {
        if !(3..=MAX_PROCEDURAL_VERTICES).contains(&self.vertices.len())
            || self.indices.is_empty()
            || self.indices.len() > MAX_PROCEDURAL_INDICES
            || !self.indices.len().is_multiple_of(3)
        {
            return Err(
                "Procedural mesh requires 3..65536 vertices and 1..65536 indexed triangles".into(),
            );
        }
        for v in &self.vertices {
            if v.position
                .iter()
                .chain(&v.uv)
                .any(|v| !v.is_finite() || v.abs() > 1_000_000.)
                || v.normal.iter().any(|v| !v.is_finite())
                || !(0.999..=1.001).contains(&v.normal.iter().map(|n| n * n).sum::<f32>())
            {
                return Err(
                    "Procedural vertices require bounded finite position/UV and unit normals"
                        .into(),
                );
            }
        }
        for t in self.indices.as_chunks::<3>().0 {
            if t.iter().any(|i| *i as usize >= self.vertices.len()) {
                return Err("Procedural index is outside vertex array".into());
            }
            let a = glam::DVec3::from_array(self.vertices[t[0] as usize].position.map(f64::from));
            let b = glam::DVec3::from_array(self.vertices[t[1] as usize].position.map(f64::from));
            let c = glam::DVec3::from_array(self.vertices[t[2] as usize].position.map(f64::from));
            if (b - a).cross(c - a).length_squared() <= 1e-24 {
                return Err("Procedural triangles must have nonzero area".into());
            }
        }
        Ok(())
    }
    /// Validate the complete replacement before changing the current value.
    pub fn replace(
        &mut self,
        vertices: Vec<ProceduralVertex>,
        indices: Vec<u32>,
    ) -> Result<(), String> {
        let candidate = Self { vertices, indices };
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }
    /// Stable content identity; caches are derived, never checkpoint state.
    pub fn content_hash(&self) -> Result<String, String> {
        self.validate()?;
        Ok(format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(self).map_err(|e| e.to_string())?)
        ))
    }
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for v in &self.vertices {
            for i in 0..3 {
                lo[i] = lo[i].min(v.position[i]);
                hi[i] = hi[i].max(v.position[i]);
            }
        }
        (lo, hi)
    }
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<ProceduralMesh>(PROCEDURAL_MESH, json!({
        "requires":["engine.transform3d@1"],
        "description":"Bounded local-space indexed triangles with explicit unit normals and UV0. Component data is checkpointed; renderer caches are transient.",
        "fields":{"vertices":{"type":"array","max_length":65536},"indices":{"type":"array","max_length":196608}}
    }), ProceduralMesh::validate)?;
    builder
        .model_registry_mut()
        .register_scene_validator(PROCEDURAL_MESH, validate_scene)
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut counts = (0, 0, 0);
    for (id, e) in &scene.entities {
        let Some(value) = e.components.get(PROCEDURAL_MESH) else {
            continue;
        };
        if let Ok(mesh) = serde_json::from_value::<ProceduralMesh>(value.clone()) {
            counts.0 += 1;
            counts.1 += mesh.vertices.len();
            counts.2 += mesh.indices.len();
        }
        if [
            "engine.mesh@1",
            "engine.terrain@1",
            "engine.shape@1",
            "engine.skin@1",
            "engine.morph_weights@1",
            "engine.sprite@1",
            "engine.tilemap@1",
            "engine.sprite_skin2d@1",
        ]
        .iter()
        .any(|name| e.components.contains_key(*name))
        {
            out.push(Diagnostic::new(
                "procedural_geometry_authority",
                format!("/entities/{id}/components/{PROCEDURAL_MESH}"),
                "Procedural geometry requires exclusive geometry authority",
            ));
        }
    }
    if counts.0 > MAX_PROCEDURAL_MESHES
        || counts.1 > MAX_PROCEDURAL_SCENE_VERTICES
        || counts.2 > MAX_PROCEDURAL_SCENE_INDICES
    {
        out.push(Diagnostic::new(
            "procedural_geometry_budget",
            "/entities",
            "Procedural scene budget exceeded (128 meshes, 262144 vertices, 786432 indices)",
        ));
    }
    out
}
