//! Serializable 2D presentation. Sprites use XY local space; tile rows advance down (-Y).
mod batches;
mod interpolation;
mod registration;
#[cfg(test)]
mod tests;

pub use batches::{
    MAX_2D_QUADS, MAX_SPRITE_BATCHES2D, SPRITE_BATCHES2D, SpriteBatch2d, SpriteBatches2d,
    SpriteInstance2d,
};
pub use interpolation::{interpolate_sprite_batches, interpolate_sprite_batches_validated_into};
pub(crate) use registration::register;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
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
    /// Pixel sprites in 3D (docs/pixel-presentation.md). Every field below is omitted
    /// from the serialized form at its default, so existing scenes keep their bytes.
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
    /// Per-sprite blend mode (`alpha` or `additive`). Omitted at default (`alpha`) so
    /// existing scenes keep their exact bytes.
    #[serde(default, skip_serializing_if = "SpriteBlend::is_default")]
    pub blend: SpriteBlend,
}
/// `Alpha` is standard straight-alpha blending; `Additive` adds `src.rgb * src.a` onto
/// the destination color while preserving destination alpha.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SpriteBlend {
    #[default]
    Alpha,
    Additive,
}
/// Where the quad lies: the entity's local XY plane (today's behaviour) or the plane
/// spanned by the primary camera's right and up vectors through the entity.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SpriteOrientation {
    #[default]
    Xy,
    CameraPlane,
}
/// `Quad` depth-tests every fragment at its own depth; `Pivot` gives every fragment
/// the depth of the entity's pivot, so a sprite is wholly in front of or behind a prop.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SpriteDepth {
    #[default]
    Quad,
    Pivot,
}
/// `Blend` is the sorted transparent path; `Cutout` draws in the opaque pass with
/// depth write and discards alpha below 0.5.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SpriteAlpha {
    #[default]
    Blend,
    Cutout,
}
macro_rules! default_check {
    ($($name:ident),*) => {$(impl $name {
        pub fn is_default(&self) -> bool {
            *self == Self::default()
        }
    })*};
}
default_check!(SpriteOrientation, SpriteDepth, SpriteAlpha, SpriteBlend);
fn is_false(value: &bool) -> bool {
    !*value
}
fn is_true(value: &bool) -> bool {
    *value
}
fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}
fn is_zero_f32(value: &f32) -> bool {
    *value == 0.
}
fn is_zero_vec2(value: &[f32; 2]) -> bool {
    value[0] == 0. && value[1] == 0.
}
fn yes() -> bool {
    true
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
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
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
/// An authored flat XY camera. Transform translation is its world-space center.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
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

const MAX_TILE_CELLS: usize = 16_384;
/// Maximum linear HDR RGB channel multiplier for 2D sprite and tilemap tints.
pub const MAX_SPRITE_TINT_RGB: f32 = 16.0;

#[inline]
pub(crate) fn validate_sprite_tint(tint: &[f32; 4]) -> Result<(), String> {
    let [r, g, b, a] = *tint;
    if !((0.0..=MAX_SPRITE_TINT_RGB).contains(&r)
        && (0.0..=MAX_SPRITE_TINT_RGB).contains(&g)
        && (0.0..=MAX_SPRITE_TINT_RGB).contains(&b)
        && (0.0..=1.0).contains(&a))
    {
        return Err(
            "Tint must contain finite linear RGBA channels with RGB in [0,16] and alpha in [0,1]"
                .into(),
        );
    }
    Ok(())
}

#[inline]
fn validate_common(texture: &str, tint: &[f32; 4], layer: i32, filter: &str) -> Result<(), String> {
    if !crate::is_lowercase_sha256(texture) {
        return Err("Texture must be a lowercase SHA256 content ID".into());
    }
    validate_sprite_tint(tint)?;
    if !(-32768..=32767).contains(&layer) || !matches!(filter, "nearest" | "linear") {
        return Err("Layer must fit signed16-bit; filter must be nearest or linear".into());
    }
    Ok(())
}
#[inline]
fn validate_size(size: &[f32; 2]) -> Result<(), String> {
    let [w, h] = *size;
    if !((0.001..=1000.).contains(&w) && (0.001..=1000.).contains(&h)) {
        Err("2D dimensions must be finite within [0.001,1000]".into())
    } else {
        Ok(())
    }
}
impl Sprite {
    pub fn validate(&self) -> Result<(), String> {
        validate_common(&self.texture, &self.tint, self.layer, &self.filter)?;
        if self.pixel_scale && self.filter == "linear" {
            return Err("pixel sprites need nearest filtering".into());
        }
        validate_sprite_geometry(&self.size, &self.anchor, &self.uv_rect)
    }
}

/// Shared quad geometry bounds for authored sprites and sampled atlas frames.
/// Texture, tint, layer and filter validation belongs to the owning Sprite.
/// Check order and diagnostics match `Sprite::validate`.
#[inline]
pub fn validate_sprite_geometry(
    size: &[f32; 2],
    anchor: &[f32; 2],
    uv_rect: &[f32; 4],
) -> Result<(), String> {
    validate_size(size)?;
    let [ax, ay] = *anchor;
    if !((0.0..=1.0).contains(&ax) && (0.0..=1.0).contains(&ay)) {
        return Err("Sprite anchor must be within [0,1]".into());
    }
    let [u0, v0, u1, v1] = *uv_rect;
    if !((0.0..=1.0).contains(&u0)
        && (0.0..=1.0).contains(&v0)
        && (0.0..=1.0).contains(&u1)
        && (0.0..=1.0).contains(&v1))
        || u0 >= u1
        || v0 >= v1
    {
        return Err(
            "UV rectangle must be [left,top,right,bottom] within [0,1] with positive area".into(),
        );
    }
    Ok(())
}

#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct TilemapFieldValues<'a> {
    pub texture: &'a str,
    pub tint: &'a [f32; 4],
    pub layer: i32,
    pub filter: &'a str,
    pub tile_size: &'a [f32; 2],
    pub atlas_columns: u32,
    pub atlas_rows: u32,
    pub columns: u32,
    pub tiles: &'a [Option<u32>],
}

#[doc(hidden)]
pub fn validate_tilemap_fields(fields: TilemapFieldValues<'_>) -> Result<(), String> {
    validate_common(fields.texture, fields.tint, fields.layer, fields.filter)?;
    validate_size(fields.tile_size)?;
    if !(1..=256).contains(&fields.atlas_columns)
        || !(1..=256).contains(&fields.atlas_rows)
        || !(1..=256).contains(&fields.columns)
        || fields.tiles.is_empty()
        || fields.tiles.len() > MAX_TILE_CELLS
        || !fields.tiles.len().is_multiple_of(fields.columns as usize)
    {
        return Err(
            "Tilemap needs a 1..256 atlas and column count, complete rows, and 1..16,384 cells"
                .into(),
        );
    }
    let frames = fields.atlas_columns * fields.atlas_rows;
    if fields.tiles.iter().flatten().any(|&tile| tile >= frames) {
        return Err("Tile index exceeds the atlas; use null for an empty cell".into());
    }
    Ok(())
}

#[doc(hidden)]
pub fn validate_camera2d_fields(
    height: f32,
    minimum_width: f32,
    viewport_insets: &[f32; 4],
    offset: &[f32; 2],
) -> Result<(), String> {
    if height.is_finite()
        && (0.1..=4000.).contains(&height)
        && minimum_width.is_finite()
        && (0.0..=4000.).contains(&minimum_width)
        && viewport_insets
            .iter()
            .all(|v| v.is_finite() && (0.0..=4096.).contains(v))
        && offset
            .iter()
            .all(|v| v.is_finite() && (-4000.0..=4000.0).contains(v))
    {
        Ok(())
    } else {
        Err("2D camera height must be within [0.1,4000], minimum_width within [0,4000], viewport_insets within [0,4096] CSS pixels, and offset within [-4000,4000]".into())
    }
}

impl Tilemap {
    pub fn validate(&self) -> Result<(), String> {
        validate_tilemap_fields(TilemapFieldValues {
            texture: &self.texture,
            tint: &self.tint,
            layer: self.layer,
            filter: &self.filter,
            tile_size: &self.tile_size,
            atlas_columns: self.atlas_columns,
            atlas_rows: self.atlas_rows,
            columns: self.columns,
            tiles: &self.tiles,
        })
    }
}
