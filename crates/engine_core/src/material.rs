//! Typed material channels and authored local lights. Their presentation carries
//! values only; GPU resources and light culling belong to the renderer.
use crate::Component;
pub use engine_model::{AlphaMode, LightKind};
use serde::{Deserialize, Serialize};
pub type RenderMaterialFeatures = engine_model::MaterialFeatures;
pub type RenderLight = engine_model::LightDefinition;

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Material {
    #[serde(default, skip_serializing_if = "engine_model::MaterialShading::is_pbr")]
    pub shading: engine_model::MaterialShading,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toon: Option<engine_model::ToonShading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<engine_model::MaterialOutline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_texture: Option<String>,
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub opacity: f32,
    #[serde(default, skip_serializing_if = "is_opaque")]
    pub alpha_mode: AlphaMode,
    #[serde(default = "half", skip_serializing_if = "is_half")]
    pub alpha_cutoff: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_texture: Option<String>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub normal_scale: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metallic_roughness_texture: Option<String>,
    #[serde(default, skip_serializing_if = "is_black")]
    pub emissive: [f32; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive_texture: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub double_sided: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occlusion_texture: Option<String>,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub occlusion_strength: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub clearcoat: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub clearcoat_roughness: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sheen: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sheen_roughness: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rim: f32,
    #[serde(default, skip_serializing_if = "is_zero_vec2")]
    pub uv_scroll: [f32; 2],
    #[serde(default, skip_serializing_if = "is_default_transforms")]
    pub texture_transforms: engine_model::MaterialTextureTransforms,
}
fn is_zero(v: &f32) -> bool {
    *v == 0.
}
fn is_zero_vec2(v: &[f32; 2]) -> bool {
    *v == [0.; 2]
}
fn is_default_transforms(v: &engine_model::MaterialTextureTransforms) -> bool {
    *v == engine_model::MaterialTextureTransforms::default()
}
fn one() -> f32 {
    1.
}
fn half() -> f32 {
    0.5
}
fn is_one(v: &f32) -> bool {
    *v == 1.
}
fn is_half(v: &f32) -> bool {
    *v == 0.5
}
fn is_opaque(v: &AlphaMode) -> bool {
    *v == AlphaMode::Opaque
}
fn is_black(v: &[f32; 3]) -> bool {
    *v == [0.; 3]
}
fn is_false(v: &bool) -> bool {
    !v
}
impl Material {
    /// None preserves the original presentation shape for legacy materials.
    pub fn features(&self) -> Option<RenderMaterialFeatures> {
        let features = RenderMaterialFeatures {
            shading: self.shading,
            toon: self.toon.clone(),
            outline: self.outline.clone(),
            opacity: self.opacity,
            alpha_mode: self.alpha_mode,
            alpha_cutoff: self.alpha_cutoff,
            normal_texture: self.normal_texture.clone(),
            normal_scale: self.normal_scale,
            metallic_roughness_texture: self.metallic_roughness_texture.clone(),
            emissive: self.emissive,
            emissive_texture: self.emissive_texture.clone(),
            double_sided: self.double_sided,
            occlusion_texture: self.occlusion_texture.clone(),
            occlusion_strength: self.occlusion_strength,
            clearcoat: self.clearcoat,
            clearcoat_roughness: self.clearcoat_roughness,
            sheen: self.sheen,
            sheen_roughness: self.sheen_roughness,
            rim: self.rim,
            uv_scroll: self.uv_scroll,
            texture_transforms: self.texture_transforms,
        };
        (features != RenderMaterialFeatures::default()).then_some(features)
    }
}

/// Shared authored light fields, wrapped solely to provide ECS component identity.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Light(pub RenderLight);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wave35_material_clearcoat_defaults_and_features_propagation() {
        let legacy: Material = serde_json::from_value(json!({
            "color": [0.2, 0.2, 0.2],
            "roughness": 0.85,
            "metallic": 0.0
        }))
        .unwrap();
        assert_eq!(legacy.clearcoat, 0.0);
        assert_eq!(legacy.clearcoat_roughness, 0.0);
        assert!(legacy.features().is_none());
        let legacy_json = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_json.get("clearcoat").is_none());
        assert!(legacy_json.get("clearcoat_roughness").is_none());

        let coated: Material = serde_json::from_value(json!({
            "color": [0.2, 0.2, 0.2],
            "roughness": 0.85,
            "metallic": 0.0,
            "clearcoat": 0.75,
            "clearcoat_roughness": 0.125
        }))
        .unwrap();
        let features = coated.features().expect("clearcoat must emit features");
        assert_eq!(features.clearcoat, 0.75);
        assert_eq!(features.clearcoat_roughness, 0.125);
        let roundtrip: Material =
            serde_json::from_value(serde_json::to_value(&coated).unwrap()).unwrap();
        assert_eq!(roundtrip, coated);
    }

    #[test]
    fn wave36_material_sheen_defaults_and_features_propagation() {
        let legacy: Material = serde_json::from_value(json!({
            "color": [0.1, 0.1, 0.1],
            "roughness": 0.9,
            "metallic": 0.0
        }))
        .unwrap();
        assert_eq!(legacy.sheen, 0.0);
        assert_eq!(legacy.sheen_roughness, 0.0);
        assert!(legacy.features().is_none());
        let legacy_json = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_json.get("sheen").is_none());
        assert!(legacy_json.get("sheen_roughness").is_none());

        let velvet: Material = serde_json::from_value(json!({
            "color": [0.1, 0.1, 0.1],
            "roughness": 0.9,
            "metallic": 0.0,
            "sheen": 0.75,
            "sheen_roughness": 0.375
        }))
        .unwrap();
        let features = velvet.features().expect("sheen must emit features");
        assert_eq!(features.sheen, 0.75);
        assert_eq!(features.sheen_roughness, 0.375);
        let roundtrip: Material =
            serde_json::from_value(serde_json::to_value(&velvet).unwrap()).unwrap();
        assert_eq!(roundtrip, velvet);
    }

    #[test]
    fn wave37_material_rim_defaults_and_features_propagation() {
        let legacy: Material = serde_json::from_value(json!({
            "color": [0.1, 0.1, 0.1],
            "roughness": 0.9,
            "metallic": 0.0
        }))
        .unwrap();
        assert_eq!(legacy.rim, 0.0);
        assert!(legacy.features().is_none());
        assert!(serde_json::to_value(&legacy).unwrap().get("rim").is_none());

        let rimmed: Material = serde_json::from_value(json!({
            "color": [0.1, 0.1, 0.1],
            "roughness": 0.9,
            "metallic": 0.0,
            "rim": 2.25
        }))
        .unwrap();
        let features = rimmed.features().expect("rim must emit features");
        assert_eq!(features.rim, 2.25);
        let roundtrip: Material =
            serde_json::from_value(serde_json::to_value(&rimmed).unwrap()).unwrap();
        assert_eq!(roundtrip, rimmed);
    }

    #[test]
    fn wave47_material_uv_scroll_defaults_and_features_propagation() {
        let legacy: Material = serde_json::from_value(json!({
            "color": [0.8, 0.8, 0.8],
            "roughness": 0.5,
            "metallic": 0.0
        }))
        .unwrap();
        assert_eq!(legacy.uv_scroll, [0.0, 0.0]);
        assert!(legacy.features().is_none());
        assert!(
            serde_json::to_value(&legacy)
                .unwrap()
                .get("uv_scroll")
                .is_none()
        );

        let scrolling: Material = serde_json::from_value(json!({
            "color": [0.8, 0.8, 0.8],
            "roughness": 0.5,
            "metallic": 0.0,
            "uv_scroll": [0.5, -0.25]
        }))
        .unwrap();
        let features = scrolling
            .features()
            .expect("non-zero uv_scroll must emit features");
        assert_eq!(features.uv_scroll, [0.5, -0.25]);
        let roundtrip: Material =
            serde_json::from_value(serde_json::to_value(&scrolling).unwrap()).unwrap();
        assert_eq!(roundtrip, scrolling);
    }
}
