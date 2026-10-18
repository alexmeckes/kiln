//! Explicit receiver projection. Decals never own collision or alter receiver geometry.
use crate::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, ComponentRegistry, Diagnostic,
    TRANSFORM,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const DECAL: &str = "engine.decal@1";
pub const MAX_DECALS: usize = 64;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DecalDefinition {
    pub receiver: String,
    pub texture: String,
    /// Local projector box extent. UV spans XY; accepts front faces along +Z.
    pub size: [f32; 3],
    pub color: [f32; 4],
    /// World geometric normal must face projector +Z by at least this cosine.
    pub normal_cos: f32,
    /// Small world projector-direction displacement to avoid coincident depth.
    pub offset: f32,
}
impl DecalDefinition {
    pub fn validate(&self) -> Result<(), String> {
        if uuid::Uuid::parse_str(&self.receiver).is_err()
            || self.texture.len() != 64
            || !self
                .texture
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self
                .size
                .iter()
                .any(|v| !v.is_finite() || !(0.001..=1000.).contains(v))
            || self
                .color
                .iter()
                .any(|v| !v.is_finite() || !(0. ..=1.).contains(v))
            || !self.normal_cos.is_finite()
            || !(0. ..=1.).contains(&self.normal_cos)
            || !self.offset.is_finite()
            || !(0. ..=0.01).contains(&self.offset)
        {
            return Err("Decal requires receiver UUID, texture SHA256, size 0.001..1000, linear RGBA/normal_cos 0..1 and offset 0..0.01".into());
        }
        Ok(())
    }
}
pub(crate) fn register(r: &mut ComponentRegistry) {
    r.register::<DecalDefinition>(DECAL,json!({"requires":[TRANSFORM],"entity_references":["/receiver"],"description":"Clipped surface mark on one explicit static mesh/primitive/terrain receiver. Projector local XY defines UV; +Z selects facing triangles. Recomputed from sampled transforms; no collision/picking changes. At most 64 decals, 131072 input and 8192 output triangles per view.","fields":{"receiver":"geometry UUID","texture":"SHA256 PNG/JPEG","size":"local XYZ box extent 0.001..1000","color":"linear RGBA 0..1","normal_cos":"0..1","offset":"world projector displacement 0..0.01"}}),DecalDefinition::validate).expect("decal contract");
    r.register_component_asset_references(
        DECAL,
        vec![AssetReferenceDeclaration::new(
            AssetKind::Texture,
            vec![AssetPathSegment::field("texture")],
        )],
    )
    .expect("decal texture");
    r.register_scene_validator("engine.decals.receivers@1", |scene| {
        let mut errors = Vec::new();
        let mut count = 0;
        for (id, e) in &scene.entities {
            let Some(value) = e.components.get(DECAL) else {
                continue;
            };
            count += 1;
            if let Ok(d) = serde_json::from_value::<DecalDefinition>(value.clone()) {
                let valid = scene.entities.get(&d.receiver).is_some_and(|receiver| {
                    ["engine.mesh@1", "engine.shape@1", crate::TERRAIN]
                        .iter()
                        .any(|k| receiver.components.contains_key(*k))
                        && !["engine.skin@1", "engine.morph_weights@1", DECAL]
                            .iter()
                            .any(|k| receiver.components.contains_key(*k))
                });
                if d.receiver == *id || !valid {
                    errors.push(Diagnostic::new(
                        "decal_receiver",
                        format!("/entities/{id}/components/{DECAL}"),
                        "Decal needs a different, nondeformed mesh/primitive/terrain receiver",
                    ));
                }
            }
        }
        if count > MAX_DECALS {
            errors.push(Diagnostic::new(
                "decal_capacity",
                "/entities",
                "At most 64 decals per scene",
            ));
        }
        errors
    })
    .expect("decal scene contract");
}
