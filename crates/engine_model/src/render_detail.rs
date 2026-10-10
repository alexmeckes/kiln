//! Camera-distance detail windows. Multiple authored mesh entities can share the
//! same origin and use adjacent half-open windows to provide explicit LOD tiers.
use crate::{ComponentRegistry, Diagnostic};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LodDefinition {
    #[serde(default)]
    pub min_distance: f32,
    #[serde(default)]
    pub max_distance: Option<f32>,
}
impl LodDefinition {
    pub fn validate(&self) -> Result<(), String> {
        if !self.min_distance.is_finite()
            || self.min_distance < 0.
            || self.min_distance > 1_000_000.
            || self
                .max_distance
                .is_some_and(|max| !max.is_finite() || max <= self.min_distance || max > 1_000_000.)
        {
            return Err("LOD requires 0 <= min_distance < max_distance <= 1000000; null max_distance is unbounded".into());
        }
        Ok(())
    }
    /// Distances use the composed entity origin in world metres, never scaled
    /// local distance. The exact threshold belongs to the more distant tier.
    pub fn visible_at(&self, distance: f32) -> bool {
        distance.is_finite()
            && distance >= self.min_distance
            && self.max_distance.is_none_or(|maximum| distance < maximum)
    }
}
pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry.register::<LodDefinition>("engine.lod@1", json!({
        "requires":["engine.transform3d@1"],
        "description":"Read-only camera-distance detail window for a mesh or primitive. Use adjacent windows on sibling representations. Color, shadows and geometric picking select the same window; authored state and physics never change.",
        "fields":{"min_distance":{"type":"number","minimum":0,"maximum":1000000,"default":0},"max_distance":{"type":"number_or_null","minimum_exclusive":"min_distance","maximum":1000000,"default":null}},
        "limits":"No hysteresis or crossfade. Applies only to this entity's 3D geometry; does not hide descendants, lights, sprites or physics."
    }), LodDefinition::validate).expect("unique LOD contract");
    registry
        .register_scene_validator("engine.lod.geometry@1", |scene| {
            scene
                .entities
                .iter()
                .filter(|(_, entity)| {
                    entity.components.contains_key("engine.lod@1")
                        && !entity.components.contains_key("engine.mesh@1")
                        && !entity.components.contains_key("engine.shape@1")
                })
                .map(|(id, _)| {
                    Diagnostic::new(
                        "lod_geometry",
                        format!("/entities/{id}/components/engine.lod@1"),
                        "LOD requires a mesh or primitive shape on the same entity",
                    )
                })
                .collect()
        })
        .expect("unique LOD owner validator");
}
