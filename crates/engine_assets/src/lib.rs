//! Shared, bounded glTF 2.0 character import for native tools and the browser.
//!
//! Mesh vertices stay in mesh-local space. Node indices are source glTF indices;
//! names are display labels, never identity. Matrices use column-major storage.
//! Skinning uses `inverse(mesh_world) * joint_world * inverse_bind` in that order.
//! No root normalization or coordinate-system conversion is performed.
#![forbid(unsafe_code)]
#[cfg(feature = "gltf-3d")]
mod animation;
#[cfg(feature = "gltf-3d")]
pub use animation::{TrackReductionConfig, reduce_baked_transform_track};
pub mod audio;
pub mod hdr;
pub mod material_program;
pub use hdr::{
    HdrImage, MAX_HDR_BYTES, MAX_HDR_HEIGHT, MAX_HDR_WIDTH, decode_hdr, encode_hdr_uncompressed,
    f32_to_f16_bits, is_hdr,
};
pub mod moldpack;
pub mod moldpack_skin;
pub mod parallel;
pub mod resource_loading;
pub use material_program::*;
mod morph;
pub use morph::morph_vertices;
#[cfg(feature = "gltf-3d")]
mod geometry;
#[cfg(feature = "gltf-3d")]
mod morph_animation;
#[cfg(feature = "gltf-3d")]
mod parse;
pub mod retarget;
pub mod rig_mapping;
pub use retarget::*;
mod retarget_anatomy;
pub use retarget_anatomy::{AnatomicalAxis, AnatomicalCalibration, ResolvedCalibration};
pub mod atlas;
pub mod bitmap_font;
pub mod texture_encode;
pub use texture_encode::{
    ResizedRgba, TextureEncodeFormat, TextureEncodeOptions, TextureEncodeOutput,
    compute_rgb_psnr_and_rms, compute_rgba_psnr_and_rms, encode_bc1_ktx2, encode_bc4_ktx2,
    encode_bc5_ktx2, encode_bc7_ktx2, encode_etc2_ktx2, encode_rgba_to_ktx2, full_mip_count,
    resize_rgba_for_compression,
};
mod texture_inspect;
pub use texture_inspect::{
    DecodedTextureRgba, TextureInspection, decode_texture_rgba, inspect_texture,
    inspect_toon_palette,
};
#[cfg(feature = "gltf-3d")]
mod textures;

mod instances;
pub mod simplify;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_GLB_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_NODES: usize = 2048;
pub const MAX_DEPTH: usize = 64;
pub const MAX_SKINS: usize = 64;
pub const MAX_JOINTS: usize = 256;
pub const MAX_PRIMITIVES: usize = 4096;
pub const MAX_VERTICES: usize = 1_000_000;
pub const MAX_MORPH_TARGETS: usize = 32;
pub const MAX_MORPH_VERTICES: usize = 4_000_000;
pub const MAX_INDICES: usize = 3_000_000;
pub const MAX_CLIPS: usize = 256;
pub const MAX_CLIP_TICKS: u32 = 216_000;
pub const MAX_ANIMATION_KEYS: usize = 1_048_576;
pub const MAX_BAKED_SAMPLES: usize = 4_000_000;
pub const SAMPLE_RATE: u32 = 60;
/// Longest glTF material name kept on a primitive, in bytes.
pub const MAX_MATERIAL_NAME_BYTES: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
}
impl Diagnostic {
    #[cold]
    #[inline(never)]
    pub(crate) fn new(code: &str, path: &str, message: &str) -> Self {
        Self {
            code: code.into(),
            path: path.into(),
            message: message.into(),
        }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn with_path(code: &str, path: String, message: &str) -> Self {
        Self {
            code: code.into(),
            path,
            message: message.into(),
        }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn with_message(code: &str, path: &str, message: String) -> Self {
        Self {
            code: code.into(),
            path: path.into(),
            message,
        }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn owned(code: &str, path: String, message: String) -> Self {
        Self {
            code: code.into(),
            path,
            message,
        }
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn indexed(code: &str, kind: &str, index: usize, message: &str) -> Self {
        Self {
            code: code.into(),
            path: format!("/{kind}/{index}"),
            message: message.into(),
        }
    }

    #[cfg(feature = "gltf-3d")]
    #[cold]
    #[inline(never)]
    pub(crate) fn primitive(code: &str, mesh: usize, prim: usize, message: &str) -> Self {
        Self {
            code: code.into(),
            path: format!("/meshes/{mesh}/primitives/{prim}"),
            message: message.into(),
        }
    }

    #[cfg(feature = "gltf-3d")]
    #[cold]
    #[inline(never)]
    pub(crate) fn primitive_sub(
        code: &str,
        mesh: usize,
        prim: usize,
        sub: &str,
        message: &str,
    ) -> Self {
        Self {
            code: code.into(),
            path: format!("/meshes/{mesh}/primitives/{prim}/{sub}"),
            message: message.into(),
        }
    }

    #[cfg(feature = "gltf-3d")]
    #[cold]
    #[inline(never)]
    pub(crate) fn channel(code: &str, anim: usize, chan: usize, message: &str) -> Self {
        Self {
            code: code.into(),
            path: format!("/animations/{anim}/channels/{chan}"),
            message: message.into(),
        }
    }
}

pub(crate) fn is_lowercase_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
#[cfg(feature = "gltf-3d")]
pub(crate) type ParseResult<T> = Result<T, Diagnostic>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NodeTransform {
    pub translation: [f32; 3],
    /// Unit quaternion in XYZW order.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}
impl NodeTransform {
    pub fn matrix(&self) -> [[f32; 4]; 4] {
        glam::Mat4::from_scale_rotation_translation(
            self.scale.into(),
            glam::Quat::from_array(self.rotation),
            self.translation.into(),
        )
        .to_cols_array_2d()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AssetNode {
    pub index: usize,
    pub name: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub local: NodeTransform,
    /// Exact composition, including shear induced by parent scale and child rotation.
    pub world_matrix: [[f32; 4]; 4],
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub active: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AssetSkin {
    pub index: usize,
    pub name: String,
    pub joints: Vec<usize>,
    /// Matrices correspond one-for-one to `joints`; omitted glTF data becomes identity.
    pub inverse_bind_matrices: Vec<[[f32; 4]; 4]>,
    pub skeleton: Option<usize>,
}
pub const DEFAULT_VERTEX_COLOR: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

fn default_vertex_color() -> [f32; 4] {
    DEFAULT_VERTEX_COLOR
}

fn is_default_vertex_color(color: &[f32; 4]) -> bool {
    *color == DEFAULT_VERTEX_COLOR
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// Unit source tangent and handedness. XYZ zero means no authored tangent;
    /// rendering may derive a frame from the deformed surface and UV gradients.
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
    #[serde(default)]
    pub uv1: [f32; 2],
    /// Optional linear RGBA per-vertex color (`COLOR_0`), defaulting to opaque white.
    #[serde(
        default = "default_vertex_color",
        skip_serializing_if = "is_default_vertex_color"
    )]
    pub color: [f32; 4],
    /// Indices into the associated skin's joint list, not glTF node indices.
    pub joints: [u16; 4],
    /// Nonnegative, normalized influences. Unskinned vertices use [1,0,0,0].
    pub weights: [f32; 4],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Material {
    /// The glTF material name when it is 1..=64 bytes; longer names cannot key a
    /// toon part mapping and stay `None`. Never read by rendering defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub color: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    pub color_texture: Option<usize>,
    pub opacity: f32,
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub normal_texture: Option<usize>,
    pub normal_scale: f32,
    pub metallic_roughness_texture: Option<usize>,
    pub emissive: [f32; 3],
    pub emissive_texture: Option<usize>,
    pub double_sided: bool,
    pub occlusion_texture: Option<usize>,
    pub occlusion_strength: f32,
    /// Color, normal, metallic/roughness, emissive, occlusion.
    pub texture_transforms: [TextureTransform; 5],
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TextureTransform {
    pub offset: [f32; 2],
    pub scale: [f32; 2],
    pub rotation: f32,
    pub tex_coord: u32,
}
impl Default for TextureTransform {
    fn default() -> Self {
        Self {
            offset: [0.; 2],
            scale: [1.; 2],
            rotation: 0.,
            tex_coord: 0,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AlphaMode {
    #[default]
    Opaque,
    Mask,
    Blend,
}
impl Material {
    pub fn texture_indices(&self) -> impl Iterator<Item = usize> {
        [
            self.color_texture,
            self.normal_texture,
            self.metallic_roughness_texture,
            self.emissive_texture,
            self.occlusion_texture,
        ]
        .into_iter()
        .flatten()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MorphTarget {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tangents: Vec<[f32; 3]>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Primitive {
    pub node: usize,
    pub mesh: usize,
    pub primitive: usize,
    pub skin: Option<usize>,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub material: Material,
    pub has_uv: bool,
    pub has_uv1: bool,
    #[serde(default)]
    pub has_color: bool,
    #[serde(default)]
    pub morph_targets: Vec<MorphTarget>,
    #[serde(default)]
    pub morph_weights: Vec<f32>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum TransformProperty {
    Translation,
    Rotation,
    Scale,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TransformTrack {
    pub node: usize,
    pub property: TransformProperty,
    /// One sample at every integer tick including tick zero and the endpoint.
    /// XYZ channels reserve W=0; quaternion channels use XYZW. Playback must
    /// use these samples at fixed ticks, not re-evaluate the source interpolation.
    pub samples: Vec<[f32; 4]>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MorphTrack {
    pub node: usize,
    /// One sample at each 60 Hz tick, in source target order.
    pub samples: Vec<Vec<f32>>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AnimationClip {
    pub index: usize,
    pub name: String,
    /// ceil(source duration * 60); the final sample holds the exact source endpoint.
    pub duration_ticks: u32,
    pub tracks: Vec<TransformTrack>,
    #[serde(default)]
    pub morph_tracks: Vec<MorphTrack>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Wrap {
    Repeat,
    Mirror,
    Clamp,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Sampler {
    pub u: Wrap,
    pub v: Wrap,
    pub mag_linear: bool,
    pub min_linear: bool,
    pub mip_linear: bool,
    pub mipmaps: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Texture {
    pub image: usize,
    pub sampler: Sampler,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    /// Decoded 8-bit RGBA bytes. Color/emissive roles interpret RGB as sRGB;
    /// normal/metallic-roughness roles interpret it as linear data. One source
    /// image may serve both roles, requiring distinct host upload/mip variants.
    pub rgba: Vec<u8>,
}
/// Bounds of the default deformed pose in glTF scene coordinates. Skin vertices
/// use joint_world * inverse_bind; unskinned vertices use mesh node_world.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CharacterAsset {
    pub rest_bounds: Bounds,
    pub nodes: Vec<AssetNode>,
    pub scene_roots: Vec<usize>,
    pub skins: Vec<AssetSkin>,
    pub primitives: Vec<Primitive>,
    pub clips: Vec<AnimationClip>,
    pub textures: BTreeMap<usize, Texture>,
    pub images: BTreeMap<usize, Image>,
    /// Embedded `image/ktx2` sources, kept block-compressed with their authored mips.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub compressed_images: BTreeMap<usize, moldpack::Ktx2Texture>,
    pub warnings: Vec<Diagnostic>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Inspection {
    pub nodes: usize,
    pub active_nodes: usize,
    pub rest_bounds: Bounds,
    pub skins: usize,
    pub primitives: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub clips: Vec<ClipSummary>,
    pub textures: usize,
    pub decoded_image_bytes: usize,
    pub morph_targets: usize,
    pub morph_vertices: usize,
    pub warnings: Vec<Diagnostic>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ClipSummary {
    pub index: usize,
    pub name: String,
    pub duration_ticks: u32,
    pub tracks: usize,
    pub samples: usize,
    pub morph_tracks: usize,
}
impl CharacterAsset {
    pub fn parse(bytes: &[u8]) -> Result<Self, Vec<Diagnostic>> {
        #[cfg(feature = "gltf-3d")]
        {
            parse::parse(bytes).map_err(|diagnostic| vec![diagnostic])
        }
        #[cfg(not(feature = "gltf-3d"))]
        {
            let _ = bytes;
            Err(vec![Diagnostic::new(
                "feature_disabled",
                "",
                "glTF 3D asset parsing is disabled in this build",
            )])
        }
    }
    pub fn inspect(&self) -> Inspection {
        Inspection {
            rest_bounds: self.rest_bounds.clone(),
            nodes: self.nodes.len(),
            active_nodes: self.nodes.iter().filter(|n| n.active).count(),
            skins: self.skins.len(),
            primitives: self.primitives.len(),
            vertices: self.primitives.iter().map(|p| p.vertices.len()).sum(),
            triangles: self.primitives.iter().map(|p| p.indices.len() / 3).sum(),
            clips: self
                .clips
                .iter()
                .map(|c| ClipSummary {
                    index: c.index,
                    name: c.name.clone(),
                    duration_ticks: c.duration_ticks,
                    tracks: c.tracks.len(),
                    morph_tracks: c.morph_tracks.len(),
                    samples: c.tracks.iter().map(|t| t.samples.len()).sum::<usize>()
                        + c.morph_tracks
                            .iter()
                            .map(|t| t.samples.iter().map(Vec::len).sum::<usize>())
                            .sum::<usize>(),
                })
                .collect(),
            textures: self.textures.len(),
            morph_targets: self.primitives.iter().map(|p| p.morph_targets.len()).sum(),
            morph_vertices: self
                .primitives
                .iter()
                .map(|p| p.morph_targets.len() * p.vertices.len())
                .sum(),
            decoded_image_bytes: self.images.values().map(|i| i.rgba.len()).sum(),
            warnings: self.warnings.clone(),
        }
    }
}

mod sprite_rig;
pub use sprite_rig::{
    RiggedSpriteVertex, SpriteRigFrame, SpriteRigOptions, SpriteRigPreparation, prepare_sprite_rig,
};

#[cfg(all(test, not(feature = "gltf-3d")))]
mod disabled_gltf_tests {
    use super::*;

    #[test]
    fn gltf_3d_disabled_returns_clean_diagnostic() {
        let err = CharacterAsset::parse(b"glTF").unwrap_err();
        assert_eq!(err.len(), 1);
        assert_eq!(err[0].code, "feature_disabled");
        assert_eq!(
            err[0].message,
            "glTF 3D asset parsing is disabled in this build"
        );
        let simplify_err = simplify::prepare(
            b"glTF",
            0,
            0,
            &simplify::SimplifyOptions {
                target_triangles: 10,
                max_error: 0.1,
            },
        )
        .err()
        .expect("simplify::prepare should report disabled gltf-3d");
        assert_eq!(
            simplify_err,
            "glTF 3D asset parsing is disabled in this build"
        );
    }
}
