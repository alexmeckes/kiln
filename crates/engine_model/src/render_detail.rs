//! Camera-distance detail windows. Multiple authored mesh entities can share the
//! same origin and use adjacent half-open windows to provide explicit LOD tiers.
use crate::{ComponentRegistry, Diagnostic};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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
                        && !entity
                            .components
                            .contains_key(crate::instances::INSTANCE_SET)
                        && !entity
                            .components
                            .contains_key(crate::instances::INSTANCE_BURST)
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

/// Immutable static representations, ordered from nearest to farthest.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MeshLevel {
    pub asset: String,
    #[serde(default)]
    pub node_index: Option<u32>,
    pub min_distance: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MeshLodDefinition {
    pub levels: Vec<MeshLevel>,
    /// Fraction of each distance interval used for complementary screen dithering.
    #[serde(default)]
    pub transition: f32,
}
impl MeshLodDefinition {
    pub fn validate(&self) -> Result<(), String> {
        if !(2..=4).contains(&self.levels.len())
            || !self.transition.is_finite()
            || !(0. ..=0.5).contains(&self.transition)
            || self.levels.first().is_none_or(|v| v.min_distance != 0.)
        {
            return Err("Mesh LOD needs2..4 levels starting at0 and transition0..0.5".into());
        }
        for (i, l) in self.levels.iter().enumerate() {
            if l.asset.len() != 64
                || !l
                    .asset
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || l.node_index.is_some_and(|n| n >= 2048)
                || !l.min_distance.is_finite()
                || !(0. ..=1_000_000.).contains(&l.min_distance)
                || i > 0 && l.min_distance <= self.levels[i - 1].min_distance
            {
                return Err("Mesh LOD requires immutable assets, node0..2047 and increasing bounded distances".into());
            }
        }
        Ok(())
    }
    pub fn sample(&self, distance: f32) -> (usize, f32) {
        let level = self
            .levels
            .iter()
            .rposition(|v| distance >= v.min_distance)
            .unwrap_or(0);
        let Some(next) = self.levels.get(level + 1) else {
            return (level, 0.);
        };
        let span = (next.min_distance - self.levels[level].min_distance) * self.transition;
        (
            level,
            if span > 0. {
                ((distance - (next.min_distance - span)) / span).clamp(0., 1.)
            } else {
                0.
            },
        )
    }
}
pub(crate) fn register_mesh_lod(registry: &mut ComponentRegistry) {
    registry.register::<MeshLodDefinition>("engine.mesh_lod@1",json!({"requires":["engine.transform3d@1","engine.mesh@1"],"description":"2..4 immutable static GLB representations, near to far. The base mesh must equal the final fallback level. Optional distance dithering; physics stays unchanged.","fields":{"levels":"array of asset,node_index,min_distance; first distance0","transition":"0..0.5"}}),MeshLodDefinition::validate).unwrap();
    registry
        .register_component_asset_references(
            "engine.mesh_lod@1",
            vec![crate::AssetReferenceDeclaration::new(
                crate::AssetKind::Mesh,
                [
                    crate::AssetPathSegment::field("levels"),
                    crate::AssetPathSegment::array_items(4),
                    crate::AssetPathSegment::field("asset"),
                ],
            )],
        )
        .unwrap();
    registry.register_scene_validator("engine.mesh_lod.owner@1",|scene|{
        scene.entities.iter().filter_map(|(id,e)| {
            let lod:MeshLodDefinition=serde_json::from_value(e.components.get("engine.mesh_lod@1")?.clone()).ok()?;
            let last=lod.levels.last()?;
            let mesh=e.components.get("engine.mesh@1");
            let conflict=["engine.skin@1","engine.morph_weights@1","engine.terrain@1","engine.shape@1","engine.lod@1"].iter().any(|c|e.components.contains_key(*c));
            (conflict || mesh.is_none_or(|m|m["asset"]!=json!(last.asset)||m.get("node_index").unwrap_or(&Value::Null)!=&json!(last.node_index))).then(||Diagnostic::new("mesh_lod_owner",format!("/entities/{id}/components/engine.mesh_lod@1"),"Static mesh LOD requires the final level as base mesh, without skin/morph/other geometry or distance-window ownership"))
        }).collect()
    }).unwrap();
}
