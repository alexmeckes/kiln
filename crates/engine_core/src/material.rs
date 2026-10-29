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
    #[serde(default, skip_serializing_if = "is_default_transforms")]
    pub texture_transforms: engine_model::MaterialTextureTransforms,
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
            texture_transforms: self.texture_transforms,
        };
        (features != RenderMaterialFeatures::default()).then_some(features)
    }
}

/// Shared authored light fields, wrapped solely to provide ECS component identity.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct Light(pub RenderLight);
