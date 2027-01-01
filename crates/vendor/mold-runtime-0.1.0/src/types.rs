//! Shared pure-data runtime types (rigid frames, PBR material metadata, animation clips, ragdoll capsules).
use crate::error::{Result, invalid};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const IDENTITY: [[f32; 3]; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
pub const MAX_BONES: usize = 256;

#[inline]
pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub(crate) fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn valid_name(s: &str) -> Result<()> {
    if s.is_empty() || s.len() > 128 || s.chars().any(char::is_control) {
        return Err(invalid("character names require 1..128 non-control bytes"));
    }
    Ok(())
}

/// Rigid 3D transform (`translation` + right-handed orthonormal `rotation` matrix).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub translation: [f32; 3],
    pub rotation: [[f32; 3]; 3],
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            translation: [0.; 3],
            rotation: IDENTITY,
        }
    }
}

impl Frame {
    /// Validate finiteness, orthonormality, and right-handedness, returning [`crate::RuntimeError`].
    pub fn validate_runtime(&self) -> Result<()> {
        if self
            .translation
            .iter()
            .chain(self.rotation.iter().flatten())
            .any(|x| !x.is_finite())
        {
            return Err(invalid("assembly frame must be finite"));
        }
        for i in 0..3 {
            for j in 0..3 {
                let d = (0..3)
                    .map(|k| f64::from(self.rotation[k][i]) * f64::from(self.rotation[k][j]))
                    .sum::<f64>();
                if (d - if i == j { 1. } else { 0. }).abs() > 1e-5 {
                    return Err(invalid("assembly frame requires orthonormal rotation"));
                }
            }
        }
        let a = self.rotation[0].map(f64::from);
        let b = self.rotation[1].map(f64::from);
        let c = self.rotation[2].map(f64::from);
        if dot(a, cross(b, c)) < 0.99999 {
            return Err(invalid("assembly rotation must preserve handedness"));
        }
        Ok(())
    }

    /// Validate finiteness, orthonormality, and right-handedness.
    pub fn validate(&self) -> Result<()> {
        self.validate_runtime()
    }

    pub fn transform_point(&self, p: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| {
            self.translation[i] + (0..3).map(|j| self.rotation[i][j] * p[j]).sum::<f32>()
        })
    }

    pub fn compose(&self, b: &Self) -> Self {
        Self {
            translation: self.transform_point(b.translation),
            rotation: std::array::from_fn(|i| {
                std::array::from_fn(|j| {
                    (0..3).map(|k| self.rotation[i][k] * b.rotation[k][j]).sum()
                })
            }),
        }
    }

    pub fn inverse(&self) -> Self {
        let rotation = std::array::from_fn(|i| std::array::from_fn(|j| self.rotation[j][i]));
        Self {
            translation: std::array::from_fn(|i| {
                -(0..3)
                    .map(|j| rotation[i][j] * self.translation[j])
                    .sum::<f32>()
            }),
            rotation,
        }
    }
}

/// Alpha blending mode for glTF / `MOLDPAK1` PBR materials.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AlphaMode {
    #[default]
    Opaque,
    Mask,
    Blend,
}

/// Texture URI and UV set index reference in a PBR material.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextureReference {
    pub uri: String,
    #[serde(default)]
    pub tex_coord: u32,
}

fn default_uv_scale() -> [f32; 2] {
    [1.0, 1.0]
}

/// 2D UV transform corresponding to glTF 2.0 `KHR_texture_transform`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UvTransform {
    #[serde(default)]
    pub offset: [f32; 2],
    #[serde(default)]
    pub rotation: f32,
    #[serde(default = "default_uv_scale")]
    pub scale: [f32; 2],
}

impl Default for UvTransform {
    fn default() -> Self {
        Self {
            offset: [0.0, 0.0],
            rotation: 0.0,
            scale: [1.0, 1.0],
        }
    }
}

/// Clearcoat layer parameters corresponding to glTF 2.0 `KHR_materials_clearcoat`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ClearcoatSpec {
    /// Clearcoat intensity in `0.0..=1.0`.
    pub factor: f32,
    /// Clearcoat roughness in `0.0..=1.0`.
    #[serde(default)]
    pub roughness: f32,
}

/// glTF 2.0 compatible metallic-roughness PBR material definition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Material {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub double_sided: bool,
    #[serde(default)]
    pub alpha_mode: Option<AlphaMode>,
    #[serde(default = "default_cutoff")]
    pub alpha_cutoff: f32,
    #[serde(default)]
    pub base_color_texture: Option<TextureReference>,
    #[serde(default)]
    pub metallic_roughness_texture: Option<TextureReference>,
    #[serde(default)]
    pub normal_texture: Option<TextureReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub emissive_factor: [f32; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occlusion_texture: Option<TextureReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occlusion_strength: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive_texture: Option<TextureReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive_strength: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uv_transform: Option<UvTransform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearcoat: Option<ClearcoatSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transmission_factor: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ior: Option<f32>,
}

impl Material {
    /// Returns `true` when any extended PBR material field (`emissive_texture`,
    /// `emissive_strength`, `uv_transform`, `clearcoat`, `transmission_factor`, or `ior`) is set.
    pub fn has_extensions(&self) -> bool {
        self.emissive_texture.is_some()
            || self.emissive_strength.is_some()
            || self.uv_transform.is_some()
            || self.clearcoat.is_some()
            || self.transmission_factor.is_some()
            || self.ior.is_some()
    }
}

/// Type alias for PBR materials stored inside `MOLDPAK1` packs.
pub type PackMaterial = Material;

fn default_cutoff() -> f32 {
    0.5
}

impl Default for Material {
    fn default() -> Self {
        Self {
            base_color: [0.7, 0.7, 0.7, 1.],
            metallic: 0.,
            roughness: 0.8,
            double_sided: false,
            alpha_mode: None,
            alpha_cutoff: 0.5,
            base_color_texture: None,
            metallic_roughness_texture: None,
            normal_texture: None,
            name: None,
            emissive_factor: [0.; 3],
            normal_scale: None,
            occlusion_texture: None,
            occlusion_strength: None,
            emissive_texture: None,
            emissive_strength: None,
            uv_transform: None,
            clearcoat: None,
            transmission_factor: None,
            ior: None,
        }
    }
}

/// Skeletal pose (per-bone local transforms and named morph-target weights).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Pose {
    /// Absolute local transforms; empty means all rest transforms.
    #[serde(default)]
    pub local_transforms: Vec<Frame>,
    #[serde(default)]
    pub morph_weights: BTreeMap<String, f32>,
}

/// Single timed keyframe in an animation [`Clip`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PoseKey {
    pub time: f32,
    pub pose: Pose,
}

/// Semantic kind of a timed animation [`ClipEvent`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ClipEventKind {
    HitFrame,
    FootstepLeft,
    FootstepRight,
    VfxTrigger,
    SoundCue,
    Custom(String),
}

fn default_clip_event_weight() -> f32 {
    1.0
}

/// Timed gameplay / audio / VFX / footstep event authored on an animation [`Clip`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ClipEvent {
    pub time: f32,
    pub kind: ClipEventKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bone: Option<String>,
    #[serde(default = "default_clip_event_weight")]
    pub weight: f32,
}

/// Named keyframed skeletal & morph animation clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Clip {
    pub name: String,
    /// Discrete STEP keys. No continuous-time safety claim.
    pub keys: Vec<PoseKey>,
    /// Optional timed gameplay/footstep/VFX/sound events authored on this clip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<ClipEvent>,
}

/// Type alias for animation clips stored inside `MOLDPAK1` packs.
pub type PackClip = Clip;

/// Angular joint limits and damping for a child bone in a ragdoll hierarchy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct JointLimit {
    /// Symmetric cone/hinge swing X half-angle in radians.
    pub swing_x_rad: f32,
    /// Symmetric swing Y half-angle in radians.
    pub swing_y_rad: f32,
    /// Minimum twist around the bone axis in radians.
    pub twist_min_rad: f32,
    /// Maximum twist around the bone axis in radians.
    pub twist_max_rad: f32,
    /// Joint angular damping coefficient.
    pub damping: f32,
}

/// Auto-fitted rest-space bounding capsule and anatomical joint metadata for one bone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct BoneCapsule {
    pub bone_index: usize,
    pub bone_name: String,
    pub parent_bone: Option<usize>,
    /// Rest-space capsule segment start point.
    pub start: [f32; 3],
    /// Rest-space capsule segment end point.
    pub end: [f32; 3],
    /// Strictly positive finite capsule radius.
    pub radius: f32,
    /// Strictly positive finite mass estimated from capsule volume and density.
    pub mass_kg: f32,
    /// Anatomical joint limits (`None` for root bones).
    pub joint_limit: Option<JointLimit>,
}
