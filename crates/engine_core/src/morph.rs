//! Mesh-local morph weights are simulation data; deformation remains presentation.
use crate::{Component, EngineBuilder, Mesh};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const MORPH_WEIGHTS: &str = "engine.morph_weights@1";
pub const MAX_MORPH_TARGETS: usize = 32;

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorphWeights {
    /// Source primitive target order. Every primitive of the selected node must
    /// have exactly this count. The renderer rejects mismatched assets.
    pub weights: Vec<f32>,
}
impl MorphWeights {
    pub fn validate(&self) -> Result<(), String> {
        if self.weights.is_empty()
            || self.weights.len() > MAX_MORPH_TARGETS
            || self.weights.iter().any(|v| !v.is_finite() || v.abs() > 8.)
        {
            return Err("Morph weights require 1..32 finite values in [-8,8]".into());
        }
        Ok(())
    }
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<MorphWeights>(MORPH_WEIGHTS, json!({
        "requires": ["engine.mesh@1", "engine.transform3d@1"],
        "description": "Mesh-local additive morph weights, applied before skinning. Stable source target order; exactly the selected mesh node's target count. Values are not normalized.",
        "fields": {"weights": {"type":"number_array", "min_length":1,"max_length":32,"minimum":-8,"maximum":8}}
    }), MorphWeights::validate)?;
    builder
        .model_registry_mut()
        .register_scene_validator(MORPH_WEIGHTS, validate_scene)
}

fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    scene
        .entities
        .iter()
        .filter(|(_, e)| e.components.contains_key(MORPH_WEIGHTS))
        .filter_map(|(id, e)| {
            let mesh = e
                .components
                .get("engine.mesh@1")
                .and_then(|v| serde_json::from_value::<Mesh>(v.clone()).ok());
            (!mesh.is_some_and(|m| m.node_index.is_some())).then(|| {
                Diagnostic::new(
                    "morph_mesh_node",
                    format!("/entities/{id}/components/{MORPH_WEIGHTS}"),
                    "Morph weights require an explicitly selected source mesh node",
                )
            })
        })
        .collect()
}
