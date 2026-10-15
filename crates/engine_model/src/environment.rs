//! Static image lighting and explicit baked irradiance; no simulation authority.
use crate::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, ComponentRegistry, Diagnostic,
    TRANSFORM, TextureTransform,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const ENVIRONMENT_LIGHTING: &str = "engine.environment_lighting@1";
pub const REFLECTION_PROBE: &str = "engine.reflection_probe@1";
pub const LIGHTMAP: &str = "engine.lightmap@1";
pub const MAX_REFLECTION_PROBES: usize = 8;
fn one() -> f32 {
    1.
}
fn enabled() -> bool {
    true
}
fn radius() -> f32 {
    10.
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentLighting {
    pub texture: String,
    #[serde(default = "one")]
    pub intensity: f32,
    #[serde(default)]
    pub rotation: f32,
    #[serde(default = "enabled")]
    pub enabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReflectionProbe {
    pub texture: String,
    #[serde(default = "radius")]
    pub radius: f32,
    #[serde(default = "one")]
    pub intensity: f32,
    #[serde(default)]
    pub rotation: f32,
    #[serde(default)]
    pub priority: i16,
    #[serde(default = "enabled")]
    pub enabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Lightmap {
    pub texture: String,
    #[serde(default = "one")]
    pub intensity: f32,
    #[serde(default)]
    pub transform: TextureTransform,
}
fn image(texture: &str, intensity: f32, rotation: f32) -> Result<(), String> {
    if texture.len() != 64
        || !texture
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || !intensity.is_finite()
        || !(0. ..=100.).contains(&intensity)
        || !rotation.is_finite()
        || rotation.abs() > 1000.
    {
        return Err("Image lighting requires a lowercase SHA256 texture, intensity0..100 and finite yaw within +/-1000 radians".into());
    }
    Ok(())
}
impl EnvironmentLighting {
    pub fn validate(&self) -> Result<(), String> {
        image(&self.texture, self.intensity, self.rotation)
    }
}
impl ReflectionProbe {
    pub fn validate(&self) -> Result<(), String> {
        image(&self.texture, self.intensity, self.rotation)?;
        if !self.radius.is_finite() || !(0.001..=100_000.).contains(&self.radius) {
            return Err("Reflection probe radius requires0.001..100000 world metres".into());
        }
        Ok(())
    }
}
impl Lightmap {
    pub fn validate(&self) -> Result<(), String> {
        image(&self.texture, self.intensity, 0.)?;
        self.transform.validate()
    }
}
pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry.register::<EnvironmentLighting>(ENVIRONMENT_LIGHTING,json!({"description":"One active static equirectangular PNG/JPEG environment. Image-derived diffuse SH and bounded importance-sampled reflections; explicit intensity and world-Y yaw. No scene capture or HDR-file import.","fields":{"texture":{"type":"string","format":"sha256"},"intensity":{"type":"number","minimum":0,"maximum":100,"default":1},"rotation":{"type":"number","minimum":-1000,"maximum":1000,"default":0},"enabled":{"type":"boolean","default":true}}}),EnvironmentLighting::validate).expect("environment contract");
    registry.register::<ReflectionProbe>(REFLECTION_PROBE,json!({"requires":[TRANSFORM],"description":"Static spherical image probe. Select per geometry owner origin by descending priority, ascending squared distance, then UUID. Radius is in world metres; transform scale does not enlarge it. No live capture, parallax correction or cross-probe blend.","fields":{"texture":{"type":"string","format":"sha256"},"radius":{"type":"number","minimum":0.001,"maximum":100000,"default":10},"intensity":{"type":"number","minimum":0,"maximum":100,"default":1},"rotation":{"type":"number","minimum":-1000,"maximum":1000,"default":0},"priority":{"type":"integer","minimum":-32768,"maximum":32767,"default":0},"enabled":{"type":"boolean","default":true}},"max_active":MAX_REFLECTION_PROBES}),ReflectionProbe::validate).expect("probe contract");
    registry.register::<Lightmap>(LIGHTMAP,json!({"requires":[TRANSFORM],"description":"Explicit baked diffuse irradiance image on one geometry owner. sRGB decoding, intensity and UV0/UV1 transform. Replaces dynamic ambient/diffuse IBL for that owner, retaining direct lights and specular IBL. No automatic baking.","fields":{"texture":{"type":"string","format":"sha256"},"intensity":{"type":"number","minimum":0,"maximum":100,"default":1},"transform":{"type":"texture_transform","tex_coord":[0,1]}}}),Lightmap::validate).expect("lightmap contract");
    for name in [ENVIRONMENT_LIGHTING, REFLECTION_PROBE, LIGHTMAP] {
        registry
            .register_component_asset_references(
                name,
                vec![AssetReferenceDeclaration {
                    kind: AssetKind::Texture,
                    path: vec![AssetPathSegment::field("texture")],
                }],
            )
            .expect("image lighting asset dependency");
    }
    registry.register_scene_validator("engine.environment.ownership@1",|scene|{
        let mut errors=vec![];let mut envs=0;let mut probes=0;
        for (id,e) in &scene.entities {
            let active=e.components.get("engine.presentation@1").and_then(|v|v.get("active")).and_then(|v|v.as_bool()).unwrap_or(true);
            if active {envs+=usize::from(e.components.get(ENVIRONMENT_LIGHTING).and_then(|v|serde_json::from_value::<EnvironmentLighting>(v.clone()).ok()).is_some_and(|v|v.enabled));probes+=usize::from(e.components.get(REFLECTION_PROBE).and_then(|v|serde_json::from_value::<ReflectionProbe>(v.clone()).ok()).is_some_and(|v|v.enabled));}
            if let Some(lightmap)=e.components.get(LIGHTMAP).and_then(|v|serde_json::from_value::<Lightmap>(v.clone()).ok()) {
                if !["engine.mesh@1","engine.shape@1",crate::TERRAIN].iter().any(|k|e.components.contains_key(*k)) {errors.push(Diagnostic::new("lightmap_owner",format!("/entities/{id}/components/{LIGHTMAP}"),"Lightmap needs a mesh, primitive or terrain on the same owner"));}
                if lightmap.transform.tex_coord==1 && !e.components.contains_key("engine.mesh@1") {errors.push(Diagnostic::new("lightmap_uv",format!("/entities/{id}/components/{LIGHTMAP}"),"Generated geometry has UV0 only"));}
            }
        }
        if envs>1 || probes>MAX_REFLECTION_PROBES {errors.push(Diagnostic::new("environment_capacity","/entities","At most one active environment and eight active reflection probes are supported"));}errors
    }).expect("image lighting scene contract");
}
