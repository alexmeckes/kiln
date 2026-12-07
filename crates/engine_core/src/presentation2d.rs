//! Serializable 2D presentation. Sprites use XY local space; tile rows advance down (-Y).
use crate::Component;
use engine_model::{SpriteAlpha, SpriteBlend, SpriteDepth, SpriteOrientation};
use serde::{Deserialize, Serialize};

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Sprite {
    pub texture: String,
    #[serde(default = "unit_size")]
    pub size: [f32; 2],
    #[serde(default = "center_anchor")]
    pub anchor: [f32; 2],
    #[serde(default = "full_uv")]
    pub uv_rect: [f32; 4],
    #[serde(default)]
    pub flip_x: bool,
    #[serde(default)]
    pub flip_y: bool,
    #[serde(default = "white")]
    pub tint: [f32; 4],
    #[serde(default)]
    pub layer: i32,
    #[serde(default = "nearest")]
    pub filter: String,
    /// Pixel sprites in 3D; omitted from the serialized form at their defaults.
    #[serde(default, skip_serializing_if = "SpriteOrientation::is_default")]
    pub orientation: SpriteOrientation,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pixel_scale: bool,
    #[serde(default, skip_serializing_if = "SpriteDepth::is_default")]
    pub depth: SpriteDepth,
    #[serde(default, skip_serializing_if = "SpriteAlpha::is_default")]
    pub alpha: SpriteAlpha,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub outline_ids: bool,
    /// Per-sprite blend mode (`alpha` or `additive`); omitted at default (`alpha`).
    #[serde(default, skip_serializing_if = "SpriteBlend::is_default")]
    pub blend: SpriteBlend,
}
impl Sprite {
    /// Any pixel-sprite field differs from its default.
    pub fn is_pixel_sprite(&self) -> bool {
        self.orientation != SpriteOrientation::Xy
            || self.pixel_scale
            || self.depth != SpriteDepth::Quad
            || self.alpha != SpriteAlpha::Blend
    }
}
impl Default for Sprite {
    fn default() -> Self {
        Self {
            texture: String::new(),
            size: unit_size(),
            anchor: center_anchor(),
            uv_rect: full_uv(),
            flip_x: false,
            flip_y: false,
            tint: white(),
            layer: 0,
            filter: nearest(),
            orientation: SpriteOrientation::default(),
            pixel_scale: false,
            depth: SpriteDepth::default(),
            alpha: SpriteAlpha::default(),
            outline_ids: true,
            blend: SpriteBlend::default(),
        }
    }
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tilemap {
    pub texture: String,
    pub tile_size: [f32; 2],
    pub atlas_columns: u32,
    pub atlas_rows: u32,
    pub columns: u32,
    pub tiles: Vec<Option<u32>>,
    #[serde(default = "white")]
    pub tint: [f32; 4],
    #[serde(default)]
    pub layer: i32,
    #[serde(default = "nearest")]
    pub filter: String,
}
impl Default for Tilemap {
    fn default() -> Self {
        Self {
            texture: String::new(),
            tile_size: unit_size(),
            atlas_columns: 1,
            atlas_rows: 1,
            columns: 1,
            tiles: vec![],
            tint: white(),
            layer: 0,
            filter: nearest(),
        }
    }
}
fn is_false(value: &bool) -> bool {
    !*value
}
fn is_true(value: &bool) -> bool {
    *value
}
fn yes() -> bool {
    true
}
fn unit_size() -> [f32; 2] {
    [1.; 2]
}
fn center_anchor() -> [f32; 2] {
    [0.5; 2]
}
fn full_uv() -> [f32; 4] {
    [0., 0., 1., 1.]
}
fn white() -> [f32; 4] {
    [1.; 4]
}
fn nearest() -> String {
    "nearest".into()
}

fn is_zero_vec2(value: &[f32; 2]) -> bool {
    value[0] == 0. && value[1] == 0.
}

/// An authored flat XY camera. Transform translation is its world-space center.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Camera2d {
    pub height: f32,
    #[serde(default)]
    pub minimum_width: f32,
    /// Reserved CSS pixels, ordered top, right, bottom, left.
    #[serde(default)]
    pub viewport_insets: [f32; 4],
    /// Presentation-time XY world-space offset (e.g., screen shake) applied without
    /// mutating the entity's simulation Transform. Omitted when `[0, 0]`.
    #[serde(default, skip_serializing_if = "is_zero_vec2")]
    pub offset: [f32; 2],
}
