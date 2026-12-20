//! Serializable 2D presentation. Sprites use XY local space; tile rows advance down (-Y).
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

pub const MAX_2D_QUADS: usize = 65_536;
pub const MAX_SPRITE_BATCHES2D: usize = 256;
pub const SPRITE_BATCHES2D: &str = "engine.sprite_batches@1";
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
#[allow(clippy::too_many_arguments)]
pub fn validate_tilemap_fields(
    texture: &str,
    tint: &[f32; 4],
    layer: i32,
    filter: &str,
    tile_size: &[f32; 2],
    atlas_columns: u32,
    atlas_rows: u32,
    columns: u32,
    tiles: &[Option<u32>],
) -> Result<(), String> {
    validate_common(texture, tint, layer, filter)?;
    validate_size(tile_size)?;
    if !(1..=256).contains(&atlas_columns)
        || !(1..=256).contains(&atlas_rows)
        || !(1..=256).contains(&columns)
        || tiles.is_empty()
        || tiles.len() > MAX_TILE_CELLS
        || !tiles.len().is_multiple_of(columns as usize)
    {
        return Err(
            "Tilemap needs a 1..256 atlas and column count, complete rows, and 1..16,384 cells"
                .into(),
        );
    }
    let frames = atlas_columns * atlas_rows;
    if tiles.iter().flatten().any(|&tile| tile >= frames) {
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
        validate_tilemap_fields(
            &self.texture,
            &self.tint,
            self.layer,
            &self.filter,
            &self.tile_size,
            self.atlas_columns,
            self.atlas_rows,
            self.columns,
            &self.tiles,
        )
    }
}

fn parse_f32_array<const N: usize>(value: &serde_json::Value) -> Option<[f32; N]> {
    let items = value.as_array()?;
    if items.len() != N {
        return None;
    }
    let mut out = [0.0f32; N];
    for (slot, item) in out.iter_mut().zip(items) {
        let f = item.as_f64()?;
        let v = f as f32;
        if !v.is_finite() {
            return None;
        }
        *slot = v;
    }
    Some(out)
}

fn validate_sprite_borrowed(value: &serde_json::Value, path: &str) -> Vec<crate::Diagnostic> {
    let fallback = || match Sprite::deserialize(value) {
        Ok(sprite) => sprite
            .validate()
            .err()
            .map(|error| vec![crate::Diagnostic::new("invalid_component", path, error)])
            .unwrap_or_default(),
        Err(error) => vec![crate::Diagnostic::new(
            "invalid_component",
            path,
            error.to_string(),
        )],
    };
    let Some(fields) = value.as_object() else {
        return fallback();
    };
    let mut texture: Option<&str> = None;
    let mut size = unit_size();
    let mut anchor = center_anchor();
    let mut uv_rect = full_uv();
    let mut tint = white();
    let mut layer = 0i32;
    let mut filter = "nearest";
    let mut pixel_scale = false;
    for (key, val) in fields {
        match key.as_str() {
            "texture" => {
                let Some(s) = val.as_str() else {
                    return fallback();
                };
                texture = Some(s);
            }
            "size" => {
                let Some(v) = parse_f32_array::<2>(val) else {
                    return fallback();
                };
                size = v;
            }
            "anchor" => {
                let Some(v) = parse_f32_array::<2>(val) else {
                    return fallback();
                };
                anchor = v;
            }
            "uv_rect" => {
                let Some(v) = parse_f32_array::<4>(val) else {
                    return fallback();
                };
                uv_rect = v;
            }
            "flip_x" | "flip_y" | "outline_ids" => {
                if val.as_bool().is_none() {
                    return fallback();
                }
            }
            "tint" => {
                let Some(v) = parse_f32_array::<4>(val) else {
                    return fallback();
                };
                tint = v;
            }
            "layer" => {
                let Some(v) = val.as_i64().and_then(|n| i32::try_from(n).ok()) else {
                    return fallback();
                };
                layer = v;
            }
            "filter" => {
                let Some(s) = val.as_str() else {
                    return fallback();
                };
                filter = s;
            }
            "orientation" => {
                if !matches!(val.as_str(), Some("xy" | "camera_plane")) {
                    return fallback();
                }
            }
            "pixel_scale" => {
                let Some(b) = val.as_bool() else {
                    return fallback();
                };
                pixel_scale = b;
            }
            "depth" => {
                if !matches!(val.as_str(), Some("quad" | "pivot")) {
                    return fallback();
                }
            }
            "alpha" => {
                if !matches!(val.as_str(), Some("blend" | "cutout")) {
                    return fallback();
                }
            }
            "blend" => {
                if !matches!(val.as_str(), Some("alpha" | "additive")) {
                    return fallback();
                }
            }
            _ => return fallback(),
        }
    }
    let Some(texture) = texture else {
        return fallback();
    };
    let result = validate_common(texture, &tint, layer, filter).and_then(|()| {
        if pixel_scale && filter == "linear" {
            return Err("pixel sprites need nearest filtering".into());
        }
        validate_sprite_geometry(&size, &anchor, &uv_rect)
    });
    result
        .err()
        .map(|error| vec![crate::Diagnostic::new("invalid_component", path, error)])
        .unwrap_or_default()
}

pub(super) fn register(registry: &mut crate::ComponentRegistry) {
    const _: () = assert!(MAX_TILE_CELLS == 16_384);
    registry
        .register::<Camera2d>(
            "engine.camera2d@1",
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"description":"Authored flat XY camera. Height and minimum_width fit inside the viewport after reserved top/right/bottom/left CSS pixels; world translation plus presentation offset appears at that area's center. At most one active camera; engine.presentation@1.active=false disables it.","fields":{"height":{"type":"number","minimum":0.1,"maximum":4000},"minimum_width":{"type":"number","minimum":0,"maximum":4000,"default":0},"viewport_insets":{"type":"number_array","length":4,"minimum":0,"maximum":4096,"default":[0,0,0,0]},"offset":{"type":"number_array","length":2,"minimum":-4000,"maximum":4000,"default":[0,0]}}}"#,
            ),
            |camera| {
                validate_camera2d_fields(
                    camera.height,
                    camera.minimum_width,
                    &camera.viewport_insets,
                    &camera.offset,
                )
            },
        )
        .expect("unique 2D camera registration");
    registry
        .register::<Sprite>(
            "engine.sprite@1",
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"description":"Transparent XY sprite, unlit unless engine.light2d_receiver@1 is attached. Anchor is measured from bottom-left; UV bounds from image top-left. Painter order: layer, world Z, entity UUID. Tint is linear RGBA with HDR RGB in [0,16] and alpha in [0,1]. Blend defaults to alpha; additive adds src.rgb * src.a to destination color. Nearest by default; linear samples mipmaps with frame-edge UV clamping. Pixel sprites in 3D: orientation camera_plane faces the primary camera; pixel_scale (pixel mode only, nearest filtering) sizes the quad to its frame pixels; depth pivot gives every fragment the entity pivot's depth; alpha cutout draws in the opaque pass with depth write (threshold 0.5) and outline_ids false opts out of the outline id buffer. In orthographic pixel mode the quad's corner snaps to the internal grid. camera_plane cannot combine with engine.light2d_receiver@1.","fields":{"texture":{"type":"string","format":"sha256","asset_kind":"texture"},"tint":{"type":"number_array","length":4,"minimum":0,"maximum":16,"default":[1,1,1,1]},"layer":{"type":"integer","minimum":-32768,"maximum":32767,"default":0},"filter":{"enum":["nearest","linear"],"default":"nearest"},"size":{"type":"number_array","length":2,"minimum":0.001,"maximum":1000,"default":[1,1]},"anchor":{"type":"number_array","length":2,"minimum":0,"maximum":1,"default":[0.5,0.5]},"uv_rect":{"type":"number_array","length":4,"minimum":0,"maximum":1,"default":[0,0,1,1]},"flip_x":{"type":"boolean","default":false},"flip_y":{"type":"boolean","default":false},"orientation":{"enum":["xy","camera_plane"],"default":"xy"},"pixel_scale":{"type":"boolean","default":false},"depth":{"enum":["quad","pivot"],"default":"quad"},"alpha":{"enum":["blend","cutout"],"default":"blend"},"outline_ids":{"type":"boolean","default":true},"blend":{"enum":["alpha","additive"],"default":"alpha"}}}"#,
            ),
            Sprite::validate,
        )
        .expect("unique sprite registration");
    registry.set_borrowed_validator("engine.sprite@1", validate_sprite_borrowed);
    registry
        .register::<Tilemap>(
            "engine.tilemap@1",
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"description":"Row-major atlas tilemap. Local top-left outer corner is (0,0); columns advance +X, rows -Y. Empty cells are null. Tilemap cells share the entity layer and batch with adjacent equal-texture sprites. Tint is linear RGBA with HDR RGB in [0,16] and alpha in [0,1].","fields":{"texture":{"type":"string","format":"sha256","asset_kind":"texture"},"tint":{"type":"number_array","length":4,"minimum":0,"maximum":16,"default":[1,1,1,1]},"layer":{"type":"integer","minimum":-32768,"maximum":32767,"default":0},"filter":{"enum":["nearest","linear"],"default":"nearest"},"tile_size":{"type":"number_array","length":2,"minimum":0.001,"maximum":1000},"atlas_columns":{"type":"integer","minimum":1,"maximum":256},"atlas_rows":{"type":"integer","minimum":1,"maximum":256},"columns":{"type":"integer","minimum":1,"maximum":256},"tiles":{"type":"array","max_length":16384,"items":"atlas frame index or null; row major"}}}"#,
            ),
            Tilemap::validate,
        )
        .expect("unique tilemap registration");
    registry.register_scene_validator("engine.presentation2d@1", |scene| {
        let mut count = 0usize;
        let mut cameras = 0usize;
        let mut diagnostics = vec![];
        for (id, entity) in &scene.entities {
            let c = &entity.components;
            if c.contains_key("engine.camera2d@1") && c.get("engine.presentation@1").and_then(|p|p["active"].as_bool())!=Some(false) {cameras+=1;}
            let sprite = c.contains_key("engine.sprite@1");
            let tilemap = c.get("engine.tilemap@1");
            if (sprite && tilemap.is_some()) || ((sprite || tilemap.is_some()) && (c.contains_key(crate::SHAPE) || c.contains_key("engine.mesh@1"))) {
                diagnostics.push(crate::Diagnostic::new("conflicting_presentation",format!("/entities/{id}/components"),"An entity can have one presentation geometry: shape, mesh, sprite, or tilemap."));
            }
            if sprite && c.contains_key("engine.light2d_receiver@1") && c["engine.sprite@1"]["orientation"].as_str()==Some("camera_plane") {
                diagnostics.push(crate::Diagnostic::new("sprite_camera_plane_light",format!("/entities/{id}/components"),"A camera_plane sprite cannot be a 2D light receiver; the 2D lighting path assumes the xy orientation."));
            }
            count += usize::from(sprite);
            count += tilemap.and_then(|v| v["tiles"].as_array()).map_or(0, Vec::len);
        }
        if count > MAX_2D_QUADS {
            diagnostics.push(crate::Diagnostic::new("sprite_limit","/entities",format!("Scene exceeds {MAX_2D_QUADS} sprite/tile cells")));
        }
        if cameras>1 {diagnostics.push(crate::Diagnostic::new("camera_limit","/entities","A scene may contain at most one active 2D camera."));}
        diagnostics
    }).expect("unique 2D scene validator");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_atlas_and_sprite_contracts() {
        let mut sprite = Sprite {
            texture: "a".repeat(64),
            ..Default::default()
        };
        assert!(sprite.validate().is_ok());
        sprite.uv_rect = [0.75, 0., 0.5, 1.];
        assert!(sprite.validate().is_err());
        let mut map = Tilemap {
            texture: "b".repeat(64),
            atlas_columns: 2,
            columns: 2,
            tiles: vec![Some(0), None, Some(1), Some(0)],
            ..Default::default()
        };
        assert!(map.validate().is_ok());
        map.tiles[0] = Some(2);
        assert!(map.validate().is_err());
        map.tiles = vec![None; 3];
        assert!(map.validate().is_err());
    }

    #[test]
    fn pixel_sprite_fields_default_to_todays_bytes_and_validate() {
        let mut sprite = Sprite {
            texture: "a".repeat(64),
            ..Default::default()
        };
        // Main's serialization before the pixel fields existed.
        let today = format!(
            r#"{{"texture":"{}","size":[1.0,1.0],"anchor":[0.5,0.5],"uv_rect":[0.0,0.0,1.0,1.0],"flip_x":false,"flip_y":false,"tint":[1.0,1.0,1.0,1.0],"layer":0,"filter":"nearest"}}"#,
            "a".repeat(64)
        );
        assert_eq!(serde_json::to_string(&sprite).unwrap(), today);
        assert_eq!(serde_json::from_str::<Sprite>(&today).unwrap(), sprite);
        assert!(!sprite.is_pixel_sprite());

        let authored = serde_json::json!({
            "texture": "a".repeat(64), "orientation": "camera_plane", "pixel_scale": true,
            "depth": "pivot", "alpha": "cutout", "outline_ids": false
        });
        let parsed: Sprite = serde_json::from_value(authored.clone()).unwrap();
        assert_eq!(parsed.orientation, SpriteOrientation::CameraPlane);
        assert_eq!(parsed.depth, SpriteDepth::Pivot);
        assert_eq!(parsed.alpha, SpriteAlpha::Cutout);
        assert!(parsed.pixel_scale && !parsed.outline_ids && parsed.is_pixel_sprite());
        assert!(parsed.validate().is_ok());
        let round: serde_json::Value = serde_json::to_value(&parsed).unwrap();
        for key in [
            "orientation",
            "pixel_scale",
            "depth",
            "alpha",
            "outline_ids",
        ] {
            assert_eq!(round[key], authored[key], "{key}");
        }

        for field in ["orientation", "depth", "alpha"] {
            let mut bad = authored.clone();
            bad[field] = "sideways".into();
            assert!(serde_json::from_value::<Sprite>(bad).is_err(), "{field}");
        }
        sprite.pixel_scale = true;
        assert!(sprite.validate().is_ok());
        sprite.filter = "linear".into();
        assert_eq!(
            sprite.validate(),
            Err("pixel sprites need nearest filtering".into())
        );
    }

    #[test]
    fn camera_plane_sprite_rejects_a_2d_light_receiver() {
        let scene = |orientation: &str| -> crate::Scene {
            serde_json::from_value(serde_json::json!({
                "schema_version": 1, "id": "e9000000-0000-4000-8000-000000000000", "label": "x",
                "entities": {"e9000000-0000-4000-8000-000000000001": {
                    "label": "s", "parent": null, "components": {
                        "engine.transform3d@1": {"translation": [0,0,0], "rotation": [0,0,0,1], "scale": [1,1,1]},
                        "engine.sprite@1": {"texture": "a".repeat(64), "orientation": orientation},
                        "engine.light2d_receiver@1": {}
                    }}}
            }))
            .unwrap()
        };
        let codes = |scene: &crate::Scene| -> Vec<String> {
            scene.validate().into_iter().map(|d| d.code).collect()
        };
        assert!(codes(&scene("camera_plane")).contains(&"sprite_camera_plane_light".to_string()));
        assert!(!codes(&scene("xy")).contains(&"sprite_camera_plane_light".to_string()));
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

/// One sprite quad in a game-owned `SpriteBatch2d`, outside the 4,096-entity cap.
/// When `id != 0`, 2-tick presentation interpolation matches instances by `id` within
/// compatible batches; otherwise instances match positionally when lengths agree.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteInstance2d {
    /// Stable caller-chosen identifier for 2-tick interpolation (`0` = positional).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub id: u32,
    /// World-space `[x, y, z]` position (XY plane plus painter depth Z).
    pub position: [f32; 3],
    /// Z-axis rotation in radians.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub rotation: f32,
    #[serde(default = "unit_size")]
    pub size: [f32; 2],
    #[serde(default = "center_anchor")]
    pub anchor: [f32; 2],
    #[serde(default = "full_uv")]
    pub uv_rect: [f32; 4],
    #[serde(default = "white")]
    pub tint: [f32; 4],
    #[serde(default, skip_serializing_if = "is_false")]
    pub flip_x: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub flip_y: bool,
}

impl Default for SpriteInstance2d {
    fn default() -> Self {
        Self {
            id: 0,
            position: [0.; 3],
            rotation: 0.,
            size: unit_size(),
            anchor: center_anchor(),
            uv_rect: full_uv(),
            tint: white(),
            flip_x: false,
            flip_y: false,
        }
    }
}

impl SpriteInstance2d {
    #[inline]
    fn is_valid_fast(&self) -> bool {
        let [x, y, z] = self.position;
        let [r, g, b, a] = self.tint;
        let [w, h] = self.size;
        let [ax, ay] = self.anchor;
        let [u0, v0, u1, v1] = self.uv_rect;
        let pos_ok = (-100_000.0..=100_000.0).contains(&x)
            & (-100_000.0..=100_000.0).contains(&y)
            & (-100_000.0..=100_000.0).contains(&z)
            & (-100_000.0..=100_000.0).contains(&self.rotation);
        let tint_ok = (0.0..=MAX_SPRITE_TINT_RGB).contains(&r)
            & (0.0..=MAX_SPRITE_TINT_RGB).contains(&g)
            & (0.0..=MAX_SPRITE_TINT_RGB).contains(&b)
            & (0.0..=1.0).contains(&a);
        let geom_ok = (0.001..=1000.0).contains(&w)
            & (0.001..=1000.0).contains(&h)
            & (0.0..=1.0).contains(&ax)
            & (0.0..=1.0).contains(&ay)
            & (0.0..=1.0).contains(&u0)
            & (0.0..=1.0).contains(&v0)
            & (0.0..=1.0).contains(&u1)
            & (0.0..=1.0).contains(&v1)
            & (u0 < u1)
            & (v0 < v1);
        pos_ok & tint_ok & geom_ok
    }

    #[cold]
    #[inline(never)]
    fn validate_slow(&self) -> Result<(), String> {
        let [x, y, z] = self.position;
        if !(-100_000.0..=100_000.0).contains(&x)
            || !(-100_000.0..=100_000.0).contains(&y)
            || !(-100_000.0..=100_000.0).contains(&z)
        {
            return Err("Sprite instance position must be finite within [-100000,100000]".into());
        }
        if !(-100_000.0..=100_000.0).contains(&self.rotation) {
            return Err("Sprite instance rotation must be finite within [-100000,100000]".into());
        }
        validate_sprite_tint(&self.tint)?;
        validate_sprite_geometry(&self.size, &self.anchor, &self.uv_rect)
    }

    #[inline]
    pub fn validate(&self) -> Result<(), String> {
        if self.is_valid_fast() {
            return Ok(());
        }
        self.validate_slow()
    }
}

/// Homogeneous batch of 2D sprite instances sharing a texture, filter, layer, and blend mode.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteBatch2d {
    pub texture: String,
    #[serde(default = "nearest")]
    pub filter: String,
    #[serde(default)]
    pub layer: i32,
    #[serde(default, skip_serializing_if = "SpriteBlend::is_default")]
    pub blend: SpriteBlend,
    #[serde(default)]
    pub instances: Vec<SpriteInstance2d>,
}

impl Default for SpriteBatch2d {
    fn default() -> Self {
        Self {
            texture: String::new(),
            filter: nearest(),
            layer: 0,
            blend: SpriteBlend::default(),
            instances: Vec::new(),
        }
    }
}

impl SpriteBatch2d {
    pub fn validate(&self) -> Result<(), String> {
        validate_common(&self.texture, &[1.; 4], self.layer, &self.filter)?;
        if self.instances.len() > MAX_2D_QUADS {
            return Err(format!(
                "Sprite batch exceeds {MAX_2D_QUADS} instance limit"
            ));
        }
        if self.instances.len() >= PARALLEL_SPRITE_THRESHOLD && crate::parallel::worker_count() > 1
        {
            return crate::parallel::try_for_each_chunk(
                self.instances.len(),
                PARALLEL_SPRITE_MIN_CHUNK,
                |range| {
                    for instance in &self.instances[range] {
                        instance.validate()?;
                    }
                    Ok(())
                },
            );
        }
        for instance in &self.instances {
            instance.validate()?;
        }
        Ok(())
    }
}

/// Game-owned collection of 2D sprite batches outside the 4,096-entity cap, sharing the
/// 65,536-quad 2D renderer budget (`MAX_2D_QUADS`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpriteBatches2d {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batches: Vec<SpriteBatch2d>,
}

impl SpriteBatches2d {
    pub fn total_instances(&self) -> usize {
        self.batches.iter().map(|b| b.instances.len()).sum()
    }

    /// Return the existing batch matching `(texture, filter, layer, blend)`, or append a new
    /// empty batch with those parameters and return a mutable reference to it.
    pub fn batch_mut(
        &mut self,
        texture: &str,
        filter: &str,
        layer: i32,
        blend: SpriteBlend,
    ) -> &mut SpriteBatch2d {
        if let Some(pos) = self.batches.iter().position(|b| {
            b.texture == texture && b.filter == filter && b.layer == layer && b.blend == blend
        }) {
            return &mut self.batches[pos];
        }
        self.batches.push(SpriteBatch2d {
            texture: texture.to_owned(),
            filter: filter.to_owned(),
            layer,
            blend,
            instances: Vec::new(),
        });
        self.batches.last_mut().expect("pushed sprite batch")
    }

    /// Push one instance into the batch matching `(texture, filter, layer, blend)`, creating
    /// the batch if it does not already exist.
    pub fn push_instance(
        &mut self,
        texture: &str,
        filter: &str,
        layer: i32,
        blend: SpriteBlend,
        instance: SpriteInstance2d,
    ) {
        self.batch_mut(texture, filter, layer, blend)
            .instances
            .push(instance);
    }

    /// Clear all instances across every batch while retaining batch entries and their
    /// allocated `Vec` capacities for zero-reallocation per-tick rebuilds.
    pub fn clear_instances(&mut self) {
        for batch in &mut self.batches {
            batch.instances.clear();
        }
    }

    /// Retain only instances matching `keep` across every batch, preserving order and
    /// allocated batch capacities.
    pub fn retain_instances(&mut self, mut keep: impl FnMut(&SpriteInstance2d) -> bool) {
        for batch in &mut self.batches {
            batch.instances.retain(&mut keep);
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.batches.len() > MAX_SPRITE_BATCHES2D {
            return Err(format!(
                "Sprite batches exceed {MAX_SPRITE_BATCHES2D}-batch limit"
            ));
        }
        let mut total = 0usize;
        for batch in &self.batches {
            batch.validate()?;
            total = total
                .checked_add(batch.instances.len())
                .ok_or("Sprite batch count overflow")?;
            if total > MAX_2D_QUADS {
                return Err(format!(
                    "Sprite batches exceed {MAX_2D_QUADS} total instances"
                ));
            }
        }
        Ok(())
    }
}

#[inline]
fn shortest_angle_2d(delta: f32) -> f32 {
    // Fast path for normal per-tick angular deltas within (-PI, PI] avoids fmodf (`rem_euclid`).
    if delta > -std::f32::consts::PI && delta <= std::f32::consts::PI {
        return delta;
    }
    let wrapped =
        (delta + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    if wrapped == -std::f32::consts::PI {
        std::f32::consts::PI
    } else {
        wrapped
    }
}

#[inline]
fn batch_key(batch: &SpriteBatch2d) -> (&str, &str, i32, SpriteBlend) {
    (&batch.texture, &batch.filter, batch.layer, batch.blend)
}

#[inline]
fn interpolate_instance(
    previous: &SpriteInstance2d,
    current: &SpriteInstance2d,
    alpha: f32,
) -> SpriteInstance2d {
    let mut out = *current;
    out.position[0] = previous.position[0] + (current.position[0] - previous.position[0]) * alpha;
    out.position[1] = previous.position[1] + (current.position[1] - previous.position[1]) * alpha;
    out.position[2] = previous.position[2] + (current.position[2] - previous.position[2]) * alpha;
    if previous.rotation != current.rotation {
        out.rotation =
            previous.rotation + shortest_angle_2d(current.rotation - previous.rotation) * alpha;
    }
    out
}

#[inline]
fn scan_instance_ids(slice: &[SpriteInstance2d]) -> (bool, bool) {
    let mut strictly_ascending_nonzero = true;
    let mut any_nonzero = false;
    let mut prev_id = 0u32;
    for inst in slice {
        let id = inst.id;
        if id != 0 {
            any_nonzero = true;
        }
        if id <= prev_id {
            strictly_ascending_nonzero = false;
            if any_nonzero {
                break;
            }
        }
        prev_id = id;
    }
    (strictly_ascending_nonzero, any_nonzero)
}

fn copy_batch_into(src: &SpriteBatch2d, dst: &mut SpriteBatch2d) {
    if dst.texture != src.texture {
        dst.texture.clone_from(&src.texture);
    }
    if dst.filter != src.filter {
        dst.filter.clone_from(&src.filter);
    }
    dst.layer = src.layer;
    dst.blend = src.blend;
    dst.instances.clear();
    dst.instances.extend_from_slice(&src.instances);
}

const PARALLEL_SPRITE_THRESHOLD: usize = 2_048;
const PARALLEL_SPRITE_MIN_CHUNK: usize = 512;

#[inline]
fn resize_instance_output(out: &mut Vec<SpriteInstance2d>, len: usize) {
    if out.len() < len {
        out.resize(len, SpriteInstance2d::default());
    } else {
        out.truncate(len);
    }
}

fn interpolate_batch_instances_into(
    prev: &[SpriteInstance2d],
    curr: &[SpriteInstance2d],
    alpha: f32,
    out: &mut Vec<SpriteInstance2d>,
) {
    if curr.is_empty() {
        out.clear();
        return;
    }
    let use_parallel =
        curr.len() >= PARALLEL_SPRITE_THRESHOLD && crate::parallel::worker_count() > 1;

    // Fused single-pass Fast Path A when `prev.len() == curr.len()`:
    // Optimistically interpolate 1:1 into `out` while verifying whether all elements
    // form either identical strictly-ascending non-zero IDs or all-zero positional IDs.
    // On steady-state frames this halves memory traffic and eliminates the serial pre-scan.
    let (both_ascending_nonzero, any_prev_id, any_curr_id) = if prev.len() == curr.len() {
        resize_instance_output(out, curr.len());
        if use_parallel {
            use std::sync::atomic::{AtomicBool, Ordering};
            let all_same_ascending = AtomicBool::new(true);
            let all_zero = AtomicBool::new(true);
            let prev_ascending = AtomicBool::new(true);
            let curr_ascending = AtomicBool::new(true);
            let any_prev_id = AtomicBool::new(false);
            let any_curr_id = AtomicBool::new(false);
            crate::parallel::for_each_chunk_mut(
                out,
                PARALLEL_SPRITE_MIN_CHUNK,
                |offset, dst_chunk| {
                    let end = offset + dst_chunk.len();
                    let prev_chunk = &prev[offset..end];
                    let curr_chunk = &curr[offset..end];
                    let mut last_prev = if offset > 0 { prev[offset - 1].id } else { 0 };
                    let mut last_curr = if offset > 0 { curr[offset - 1].id } else { 0 };
                    let mut c_same_asc = true;
                    let mut c_all_zero = true;
                    let mut c_prev_asc = true;
                    let mut c_curr_asc = true;
                    let mut c_any_prev = false;
                    let mut c_any_curr = false;
                    for (dst, (p, c)) in dst_chunk
                        .iter_mut()
                        .zip(prev_chunk.iter().zip(curr_chunk.iter()))
                    {
                        let pid = p.id;
                        let cid = c.id;
                        if pid != 0 {
                            c_any_prev = true;
                            c_all_zero = false;
                        }
                        if cid != 0 {
                            c_any_curr = true;
                            c_all_zero = false;
                        }
                        if pid <= last_prev {
                            c_prev_asc = false;
                            c_same_asc = false;
                        }
                        if cid <= last_curr {
                            c_curr_asc = false;
                            c_same_asc = false;
                        }
                        if pid != cid {
                            c_same_asc = false;
                        }
                        last_prev = pid;
                        last_curr = cid;
                        *dst = interpolate_instance(p, c, alpha);
                    }
                    if !c_same_asc {
                        all_same_ascending.store(false, Ordering::Relaxed);
                    }
                    if !c_all_zero {
                        all_zero.store(false, Ordering::Relaxed);
                    }
                    if !c_prev_asc {
                        prev_ascending.store(false, Ordering::Relaxed);
                    }
                    if !c_curr_asc {
                        curr_ascending.store(false, Ordering::Relaxed);
                    }
                    if c_any_prev {
                        any_prev_id.store(true, Ordering::Relaxed);
                    }
                    if c_any_curr {
                        any_curr_id.store(true, Ordering::Relaxed);
                    }
                },
            );
            if all_same_ascending.load(Ordering::Relaxed) || all_zero.load(Ordering::Relaxed) {
                return;
            }
            (
                prev_ascending.load(Ordering::Relaxed) && curr_ascending.load(Ordering::Relaxed),
                any_prev_id.load(Ordering::Relaxed),
                any_curr_id.load(Ordering::Relaxed),
            )
        } else {
            let mut all_same_ascending = true;
            let mut prev_ascending = true;
            let mut curr_ascending = true;
            let mut any_prev_id = false;
            let mut any_curr_id = false;
            let mut last_prev = 0u32;
            let mut last_curr = 0u32;
            for (dst, (p, c)) in out.iter_mut().zip(prev.iter().zip(curr.iter())) {
                let pid = p.id;
                let cid = c.id;
                if pid != 0 {
                    any_prev_id = true;
                }
                if cid != 0 {
                    any_curr_id = true;
                }
                if pid <= last_prev {
                    prev_ascending = false;
                    all_same_ascending = false;
                }
                if cid <= last_curr {
                    curr_ascending = false;
                    all_same_ascending = false;
                }
                if pid != cid {
                    all_same_ascending = false;
                }
                last_prev = pid;
                last_curr = cid;
                *dst = interpolate_instance(p, c, alpha);
            }
            if all_same_ascending || (!any_prev_id && !any_curr_id) {
                return;
            }
            (prev_ascending && curr_ascending, any_prev_id, any_curr_id)
        }
    } else {
        let (prev_asc, any_p) = scan_instance_ids(prev);
        let (curr_asc, any_c) = scan_instance_ids(curr);
        (prev_asc && curr_asc, any_p, any_c)
    };

    // Fast path B (zero-alloc two-pointer merge): strictly ascending non-zero IDs with
    // spawns or despawns between ticks.
    if both_ascending_nonzero {
        if use_parallel {
            resize_instance_output(out, curr.len());
            crate::parallel::for_each_chunk_mut(
                out,
                PARALLEL_SPRITE_MIN_CHUNK,
                |offset, dst_chunk| {
                    let curr_chunk = &curr[offset..offset + dst_chunk.len()];
                    let mut pi = prev.partition_point(|p| p.id < curr_chunk[0].id);
                    for (dst, c) in dst_chunk.iter_mut().zip(curr_chunk) {
                        while pi < prev.len() && prev[pi].id < c.id {
                            pi += 1;
                        }
                        if pi < prev.len() && prev[pi].id == c.id {
                            *dst = interpolate_instance(&prev[pi], c, alpha);
                            pi += 1;
                        } else {
                            *dst = *c;
                        }
                    }
                },
            );
        } else {
            out.clear();
            out.reserve(curr.len());
            let mut pi = 0usize;
            for c in curr {
                while pi < prev.len() && prev[pi].id < c.id {
                    pi += 1;
                }
                if pi < prev.len() && prev[pi].id == c.id {
                    out.push(interpolate_instance(&prev[pi], c, alpha));
                    pi += 1;
                } else {
                    out.push(*c);
                }
            }
        }
        return;
    }

    // General fallback: arbitrary, unsorted, mixed zero/non-zero, or duplicate IDs.
    let prev_by_id = if any_prev_id && any_curr_id {
        let mut map = std::collections::HashMap::<u32, Option<usize>>::with_capacity(prev.len());
        for (idx, inst) in prev.iter().enumerate() {
            if inst.id != 0 {
                map.entry(inst.id)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(idx));
            }
        }
        Some(map)
    } else {
        None
    };
    let positional_ok = prev.len() == curr.len();
    if use_parallel {
        resize_instance_output(out, curr.len());
        crate::parallel::for_each_chunk_mut(out, PARALLEL_SPRITE_MIN_CHUNK, |offset, dst_chunk| {
            let curr_chunk = &curr[offset..offset + dst_chunk.len()];
            for (local_idx, (dst, c)) in dst_chunk.iter_mut().zip(curr_chunk).enumerate() {
                let idx = offset + local_idx;
                let matched = if c.id != 0 {
                    prev_by_id
                        .as_ref()
                        .and_then(|map| map.get(&c.id).copied().flatten())
                        .map(|prev_idx| &prev[prev_idx])
                } else if positional_ok {
                    let candidate = &prev[idx];
                    (candidate.id == 0).then_some(candidate)
                } else {
                    None
                };
                *dst = match matched {
                    Some(p) => interpolate_instance(p, c, alpha),
                    None => *c,
                };
            }
        });
    } else {
        out.clear();
        out.reserve(curr.len());
        for (idx, c) in curr.iter().enumerate() {
            let matched = if c.id != 0 {
                prev_by_id
                    .as_ref()
                    .and_then(|map| map.get(&c.id).copied().flatten())
                    .map(|prev_idx| &prev[prev_idx])
            } else if positional_ok {
                let candidate = &prev[idx];
                (candidate.id == 0).then_some(candidate)
            } else {
                None
            };
            out.push(match matched {
                Some(p) => interpolate_instance(p, c, alpha),
                None => *c,
            });
        }
    }
}

fn interpolate_sprite_batches_core(
    previous: &SpriteBatches2d,
    current: &SpriteBatches2d,
    alpha: f32,
    out: &mut SpriteBatches2d,
) {
    out.batches.truncate(current.batches.len());
    if alpha >= 1.0 || previous.batches.is_empty() {
        for (idx, curr_batch) in current.batches.iter().enumerate() {
            if let Some(dst) = out.batches.get_mut(idx) {
                copy_batch_into(curr_batch, dst);
            } else {
                out.batches.push(curr_batch.clone());
            }
        }
        return;
    }

    let mut total_instances = 0usize;
    let mut max_batch_len = 0usize;
    for batch in &current.batches {
        total_instances += batch.instances.len();
        max_batch_len = max_batch_len.max(batch.instances.len());
    }
    let parallelize_across_batches = current.batches.len() >= 2
        && total_instances >= PARALLEL_SPRITE_THRESHOLD
        && max_batch_len < PARALLEL_SPRITE_THRESHOLD
        && crate::parallel::worker_count() > 1;

    if parallelize_across_batches {
        let mut prev_matches: Vec<Option<usize>> = Vec::with_capacity(current.batches.len());
        for (batch_idx, curr_batch) in current.batches.iter().enumerate() {
            let key = batch_key(curr_batch);
            let prev_idx = previous
                .batches
                .get(batch_idx)
                .filter(|candidate| batch_key(candidate) == key)
                .map(|_| batch_idx)
                .or_else(|| {
                    let rank = current.batches[..batch_idx]
                        .iter()
                        .filter(|prior| batch_key(prior) == key)
                        .count();
                    previous
                        .batches
                        .iter()
                        .enumerate()
                        .filter(|(_, candidate)| batch_key(candidate) == key)
                        .nth(rank)
                        .map(|(idx, _)| idx)
                });
            prev_matches.push(prev_idx);
            if batch_idx == out.batches.len() {
                out.batches.push(SpriteBatch2d {
                    texture: curr_batch.texture.clone(),
                    filter: curr_batch.filter.clone(),
                    layer: curr_batch.layer,
                    blend: curr_batch.blend,
                    instances: Vec::with_capacity(curr_batch.instances.len()),
                });
            }
        }
        crate::parallel::for_each_chunk_mut(&mut out.batches, 1, |offset, dst_chunk| {
            for (local_idx, dst) in dst_chunk.iter_mut().enumerate() {
                let batch_idx = offset + local_idx;
                let curr_batch = &current.batches[batch_idx];
                let Some(prev_idx) = prev_matches[batch_idx] else {
                    copy_batch_into(curr_batch, dst);
                    continue;
                };
                if dst.texture != curr_batch.texture {
                    dst.texture.clone_from(&curr_batch.texture);
                }
                if dst.filter != curr_batch.filter {
                    dst.filter.clone_from(&curr_batch.filter);
                }
                dst.layer = curr_batch.layer;
                dst.blend = curr_batch.blend;
                interpolate_batch_instances_into(
                    &previous.batches[prev_idx].instances,
                    &curr_batch.instances,
                    alpha,
                    &mut dst.instances,
                );
            }
        });
        return;
    }

    for (batch_idx, curr_batch) in current.batches.iter().enumerate() {
        let key = batch_key(curr_batch);
        let prev_batch = previous
            .batches
            .get(batch_idx)
            .filter(|candidate| batch_key(candidate) == key)
            .or_else(|| {
                let rank = current.batches[..batch_idx]
                    .iter()
                    .filter(|prior| batch_key(prior) == key)
                    .count();
                previous
                    .batches
                    .iter()
                    .filter(|candidate| batch_key(candidate) == key)
                    .nth(rank)
            });

        if batch_idx == out.batches.len() {
            out.batches.push(SpriteBatch2d {
                texture: curr_batch.texture.clone(),
                filter: curr_batch.filter.clone(),
                layer: curr_batch.layer,
                blend: curr_batch.blend,
                instances: Vec::with_capacity(curr_batch.instances.len()),
            });
        }
        let dst = &mut out.batches[batch_idx];
        let Some(prev_batch) = prev_batch else {
            copy_batch_into(curr_batch, dst);
            continue;
        };
        if dst.texture != curr_batch.texture {
            dst.texture.clone_from(&curr_batch.texture);
        }
        if dst.filter != curr_batch.filter {
            dst.filter.clone_from(&curr_batch.filter);
        }
        dst.layer = curr_batch.layer;
        dst.blend = curr_batch.blend;
        interpolate_batch_instances_into(
            &prev_batch.instances,
            &curr_batch.instances,
            alpha,
            &mut dst.instances,
        );
    }
}

/// Interpolate two already-validated [`SpriteBatches2d`] snapshots at `alpha` in `[0, 1]`
/// directly into `out`, reusing `out`'s existing batch and instance `Vec` capacities.
///
/// Callers must pass validated snapshots (such as captured simulation frames). Uses zero-alloc
/// direct and two-pointer fast paths whenever instance IDs are strictly ascending non-zero (or
/// all zero with matching lengths), falling back to a hash lookup for arbitrary/unsorted IDs.
pub fn interpolate_sprite_batches_validated_into(
    previous: &SpriteBatches2d,
    current: &SpriteBatches2d,
    alpha: f32,
    out: &mut SpriteBatches2d,
) -> Result<(), String> {
    if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
        return Err("Sprite batch interpolation alpha must be finite within 0..1".into());
    }
    interpolate_sprite_batches_core(previous, current, alpha, out);
    Ok(())
}

/// Interpolate two validated [`SpriteBatches2d`] snapshots for presentation at `alpha` in `[0, 1]`.
///
/// Batches match by `(texture, filter, layer, blend)` (fast-pathing identical indices, then
/// matching by occurrence rank). Within a matched batch, instances with a non-zero `id` match
/// uniquely by `id`; instances with `id == 0` match positionally when batch lengths agree.
/// Unmatched instances snap cleanly to `current`. `position` interpolates linearly and `rotation`
/// follows the shortest angular arc.
pub fn interpolate_sprite_batches(
    previous: &SpriteBatches2d,
    current: &SpriteBatches2d,
    alpha: f32,
) -> Result<SpriteBatches2d, String> {
    if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
        return Err("Sprite batch interpolation alpha must be finite within 0..1".into());
    }
    current.validate()?;
    if alpha >= 1.0 || previous.batches.is_empty() {
        return Ok(current.clone());
    }
    previous.validate()?;
    let mut out = SpriteBatches2d {
        batches: Vec::with_capacity(current.batches.len()),
    };
    interpolate_sprite_batches_core(previous, current, alpha, &mut out);
    Ok(out)
}

#[cfg(test)]
mod wave2_tests {
    use super::*;
    use crate::ComponentRegistry;

    fn built_in_2d_registry() -> ComponentRegistry {
        let mut registry = ComponentRegistry::new();
        register(&mut registry);
        registry
    }

    fn sample_sprite_json() -> serde_json::Value {
        serde_json::json!({
            "texture": "a".repeat(64),
            "size": [1.0, 1.0],
            "anchor": [0.5, 0.5],
            "uv_rect": [0.0, 0.0, 1.0, 1.0],
            "tint": [1.0, 1.0, 1.0, 1.0],
            "layer": 0,
            "filter": "nearest"
        })
    }

    #[test]
    fn sprite_blend_defaults_omitted_and_additive_roundtrips() {
        let sprite = Sprite {
            texture: "a".repeat(64),
            ..Default::default()
        };
        let encoded = serde_json::to_value(&sprite).unwrap();
        assert!(encoded.get("blend").is_none());

        let additive = Sprite {
            texture: "a".repeat(64),
            blend: SpriteBlend::Additive,
            ..Default::default()
        };
        let encoded_add = serde_json::to_value(&additive).unwrap();
        assert_eq!(
            encoded_add.get("blend"),
            Some(&serde_json::json!("additive"))
        );
        let decoded: Sprite = serde_json::from_value(encoded_add.clone()).unwrap();
        assert_eq!(decoded.blend, SpriteBlend::Additive);

        let registry = built_in_2d_registry();
        assert!(
            registry
                .validate_component("engine.sprite@1", &encoded_add)
                .is_empty()
        );

        let mut bad = sample_sprite_json();
        bad["blend"] = serde_json::json!("multiply");
        assert!(
            !registry
                .validate_component("engine.sprite@1", &bad)
                .is_empty()
        );
    }

    #[test]
    fn hdr_linear_tint_bounds_on_sprite_tilemap_and_batch_instance() {
        let registry = built_in_2d_registry();

        let mut hdr = sample_sprite_json();
        hdr["tint"] = serde_json::json!([2.5, 16.0, 0.0, 1.0]);
        assert!(
            registry
                .validate_component("engine.sprite@1", &hdr)
                .is_empty()
        );

        hdr["tint"] = serde_json::json!([16.1, 1.0, 1.0, 1.0]);
        assert!(
            !registry
                .validate_component("engine.sprite@1", &hdr)
                .is_empty()
        );

        hdr["tint"] = serde_json::json!([1.0, 1.0, 1.0, 1.05]);
        assert!(
            !registry
                .validate_component("engine.sprite@1", &hdr)
                .is_empty()
        );

        let mut tilemap = serde_json::json!({
            "texture": "b".repeat(64),
            "columns": 1,
            "tile_size": [1.0, 1.0],
            "atlas_columns": 1,
            "atlas_rows": 1,
            "tiles": [0],
            "tint": [4.0, 2.0, 0.5, 0.8]
        });
        assert!(
            registry
                .validate_component("engine.tilemap@1", &tilemap)
                .is_empty()
        );
        tilemap["tint"] = serde_json::json!([4.0, 2.0, 0.5, 1.5]);
        assert!(
            !registry
                .validate_component("engine.tilemap@1", &tilemap)
                .is_empty()
        );

        let mut inst = SpriteInstance2d {
            tint: [3.5, 1.0, 0.25, 0.9],
            ..Default::default()
        };
        assert!(inst.validate().is_ok());
        inst.tint = [17.0, 1.0, 1.0, 1.0];
        assert!(inst.validate().is_err());
    }

    #[test]
    fn camera2d_offset_omitted_at_zero_and_bounded() {
        let default_cam = Camera2d {
            height: 10.0,
            minimum_width: 0.0,
            viewport_insets: [0.0; 4],
            offset: [0.0; 2],
        };
        let encoded = serde_json::to_value(&default_cam).unwrap();
        assert!(encoded.get("offset").is_none());

        let registry = built_in_2d_registry();
        let shifted = serde_json::json!({
            "height": 10.0,
            "offset": [1.5, -2.25]
        });
        assert!(
            registry
                .validate_component("engine.camera2d@1", &shifted)
                .is_empty()
        );
        let decoded: Camera2d = serde_json::from_value(shifted).unwrap();
        assert_eq!(decoded.offset, [1.5, -2.25]);

        let out_of_bounds = serde_json::json!({
            "height": 10.0,
            "offset": [4001.0, 0.0]
        });
        assert!(
            !registry
                .validate_component("engine.camera2d@1", &out_of_bounds)
                .is_empty()
        );
    }

    #[test]
    fn sprite_batches_support_over_entity_cap_and_interpolate_by_id_and_position() {
        let mut prev_instances = Vec::with_capacity(5000);
        let mut curr_instances = Vec::with_capacity(5000);
        for i in 0..5000u32 {
            let id = i + 1;
            prev_instances.push(SpriteInstance2d {
                id,
                position: [i as f32, 0.0, 0.0],
                rotation: 3.0,
                ..Default::default()
            });
            curr_instances.push(SpriteInstance2d {
                id,
                position: [i as f32 + 2.0, 4.0, 1.0],
                rotation: -3.0,
                ..Default::default()
            });
        }
        // Reverse order in current to verify ID matching rather than positional matching.
        curr_instances.reverse();
        // Add a newly spawned instance (id 9999) that must snap to current.
        curr_instances.push(SpriteInstance2d {
            id: 9999,
            position: [42.0, -7.0, 0.5],
            rotation: 0.25,
            ..Default::default()
        });

        let prev = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: "b".repeat(64),
                blend: SpriteBlend::Additive,
                instances: prev_instances,
                ..Default::default()
            }],
        };
        let curr = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: "b".repeat(64),
                blend: SpriteBlend::Additive,
                instances: curr_instances,
                ..Default::default()
            }],
        };
        assert_eq!(curr.total_instances(), 5001);
        assert!(curr.validate().is_ok());

        let mid = interpolate_sprite_batches(&prev, &curr, 0.5).unwrap();
        assert_eq!(mid.batches.len(), 1);
        assert_eq!(mid.batches[0].instances.len(), 5001);
        // First element in reversed curr is id 5000 (i = 4999)
        let first = &mid.batches[0].instances[0];
        assert_eq!(first.id, 5000);
        assert!((first.position[0] - 5000.0).abs() < 1e-4);
        assert!((first.position[1] - 2.0).abs() < 1e-4);
        assert!((first.position[2] - 0.5).abs() < 1e-4);
        // Shortest arc from 3.0 to -3.0 crosses +PI (~3.14159)
        assert!((first.rotation - std::f32::consts::PI).abs() < 1e-4);
        // Newly spawned instance snaps directly to current
        let spawned = mid.batches[0].instances.last().unwrap();
        assert_eq!(spawned.id, 9999);
        assert_eq!(spawned.position, [42.0, -7.0, 0.5]);

        // Exceeding MAX_2D_QUADS is rejected.
        let too_many = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: "b".repeat(64),
                instances: vec![SpriteInstance2d::default(); MAX_2D_QUADS + 1],
                ..Default::default()
            }],
        };
        assert!(too_many.validate().is_err());
    }

    #[test]
    fn sprite_batches_builders_reuse_matching_batches_and_retain_capacity() {
        let tex_a = "a".repeat(64);
        let tex_b = "b".repeat(64);
        let mut batches = SpriteBatches2d::default();
        batches.push_instance(
            &tex_a,
            "nearest",
            0,
            SpriteBlend::Alpha,
            SpriteInstance2d {
                id: 1,
                ..Default::default()
            },
        );
        batches.push_instance(
            &tex_a,
            "nearest",
            0,
            SpriteBlend::Alpha,
            SpriteInstance2d {
                id: 2,
                ..Default::default()
            },
        );
        batches.push_instance(
            &tex_b,
            "linear",
            2,
            SpriteBlend::Additive,
            SpriteInstance2d {
                id: 3,
                ..Default::default()
            },
        );
        assert_eq!(batches.batches.len(), 2);
        assert_eq!(batches.total_instances(), 3);
        assert_eq!(
            batches
                .batch_mut(&tex_a, "nearest", 0, SpriteBlend::Alpha)
                .instances
                .len(),
            2
        );

        batches.retain_instances(|inst| inst.id % 2 == 1);
        assert_eq!(batches.total_instances(), 2);
        assert_eq!(batches.batches[0].instances.len(), 1);
        assert_eq!(batches.batches[0].instances[0].id, 1);
        assert_eq!(batches.batches[1].instances.len(), 1);
        assert_eq!(batches.batches[1].instances[0].id, 3);

        let cap0 = batches.batches[0].instances.capacity();
        batches.clear_instances();
        assert_eq!(batches.batches.len(), 2);
        assert_eq!(batches.total_instances(), 0);
        assert_eq!(batches.batches[0].instances.capacity(), cap0);
        assert!(batches.validate().is_ok());
    }

    #[test]
    fn interpolate_sprite_batches_fast_paths_match_fallback_and_reuse_capacity() {
        let tex = "a".repeat(64);

        // 1. Fast path A: strictly ascending 1:1 IDs + buffer reuse via validated_into.
        let prev_a = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: (1..=64u32)
                    .map(|id| SpriteInstance2d {
                        id,
                        position: [id as f32, 0.0, 0.0],
                        rotation: 0.2,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
        };
        let curr_a = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: (1..=64u32)
                    .map(|id| SpriteInstance2d {
                        id,
                        position: [id as f32 + 4.0, 2.0, 0.0],
                        rotation: 0.6,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
        };
        let mut scratch = SpriteBatches2d::default();
        interpolate_sprite_batches_validated_into(&prev_a, &curr_a, 0.5, &mut scratch).unwrap();
        let expected_a = interpolate_sprite_batches(&prev_a, &curr_a, 0.5).unwrap();
        assert_eq!(scratch, expected_a);
        assert!((scratch.batches[0].instances[0].position[0] - 3.0).abs() < 1e-5);
        assert!((scratch.batches[0].instances[0].rotation - 0.4).abs() < 1e-5);

        let ptr_before = scratch.batches[0].instances.as_ptr();
        let cap_before = scratch.batches[0].instances.capacity();
        interpolate_sprite_batches_validated_into(&prev_a, &curr_a, 0.25, &mut scratch).unwrap();
        assert_eq!(scratch.batches[0].instances.as_ptr(), ptr_before);
        assert_eq!(scratch.batches[0].instances.capacity(), cap_before);
        assert!((scratch.batches[0].instances[0].position[0] - 2.0).abs() < 1e-5);

        // 2. Fast path B: two-pointer merge with despawned ID (2) and newly spawned ID (4).
        let prev_b = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: vec![
                    SpriteInstance2d {
                        id: 1,
                        position: [0.0, 0.0, 0.0],
                        rotation: 3.0,
                        ..Default::default()
                    },
                    SpriteInstance2d {
                        id: 2,
                        position: [10.0, 0.0, 0.0],
                        ..Default::default()
                    },
                    SpriteInstance2d {
                        id: 3,
                        position: [20.0, 0.0, 0.0],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
        };
        let curr_b = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: vec![
                    SpriteInstance2d {
                        id: 1,
                        position: [2.0, 0.0, 0.0],
                        rotation: -3.0,
                        ..Default::default()
                    },
                    SpriteInstance2d {
                        id: 3,
                        position: [24.0, 0.0, 0.0],
                        ..Default::default()
                    },
                    SpriteInstance2d {
                        id: 4,
                        position: [99.0, 0.0, 0.0],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
        };
        interpolate_sprite_batches_validated_into(&prev_b, &curr_b, 0.5, &mut scratch).unwrap();
        assert_eq!(scratch.batches[0].instances.len(), 3);
        assert!((scratch.batches[0].instances[0].position[0] - 1.0).abs() < 1e-5);
        assert!((scratch.batches[0].instances[0].rotation - std::f32::consts::PI).abs() < 1e-4);
        assert!((scratch.batches[0].instances[1].position[0] - 22.0).abs() < 1e-5);
        // Spawned id 4 snaps directly to current.
        assert_eq!(scratch.batches[0].instances[2].position[0], 99.0);

        // 3. Fallback path: duplicate IDs in prev snap cleanly rather than mis-interpolating.
        let prev_dup = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: vec![
                    SpriteInstance2d {
                        id: 7,
                        position: [0.0, 0.0, 0.0],
                        ..Default::default()
                    },
                    SpriteInstance2d {
                        id: 7,
                        position: [5.0, 0.0, 0.0],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
        };
        let curr_dup = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex,
                instances: vec![SpriteInstance2d {
                    id: 7,
                    position: [10.0, 0.0, 0.0],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let dup_out = interpolate_sprite_batches(&prev_dup, &curr_dup, 0.5).unwrap();
        assert_eq!(dup_out.batches[0].instances[0].position[0], 10.0);
    }

    fn assert_instances_bit_exact(actual: &[SpriteInstance2d], expected: &[SpriteInstance2d]) {
        assert_eq!(actual.len(), expected.len());
        for (idx, (a, b)) in actual.iter().zip(expected.iter()).enumerate() {
            assert_eq!(a.id, b.id, "id mismatch at {idx}");
            assert_eq!(
                [
                    a.position[0].to_bits(),
                    a.position[1].to_bits(),
                    a.position[2].to_bits()
                ],
                [
                    b.position[0].to_bits(),
                    b.position[1].to_bits(),
                    b.position[2].to_bits()
                ],
                "position bits mismatch at {idx}"
            );
            assert_eq!(
                a.rotation.to_bits(),
                b.rotation.to_bits(),
                "rotation bits mismatch at {idx}"
            );
            assert_eq!(a.flip_x, b.flip_x, "flip_x mismatch at {idx}");
            assert_eq!(a.flip_y, b.flip_y, "flip_y mismatch at {idx}");
            assert_eq!(a, b, "instance mismatch at {idx}");
        }
    }

    fn sequential_oracle_batch(
        prev: &[SpriteInstance2d],
        curr: &[SpriteInstance2d],
        alpha: f32,
    ) -> Vec<SpriteInstance2d> {
        let any_prev_id = prev.iter().any(|i| i.id != 0);
        let any_curr_id = curr.iter().any(|i| i.id != 0);
        let prev_by_id = if any_prev_id && any_curr_id {
            let mut map =
                std::collections::HashMap::<u32, Option<usize>>::with_capacity(prev.len());
            for (idx, inst) in prev.iter().enumerate() {
                if inst.id != 0 {
                    map.entry(inst.id)
                        .and_modify(|slot| *slot = None)
                        .or_insert(Some(idx));
                }
            }
            Some(map)
        } else {
            None
        };
        let positional_ok = prev.len() == curr.len();
        curr.iter()
            .enumerate()
            .map(|(idx, c)| {
                let matched = if c.id != 0 {
                    prev_by_id
                        .as_ref()
                        .and_then(|map| map.get(&c.id).copied().flatten())
                        .map(|prev_idx| &prev[prev_idx])
                } else if positional_ok {
                    let candidate = &prev[idx];
                    (candidate.id == 0).then_some(candidate)
                } else {
                    None
                };
                match matched {
                    Some(p) => interpolate_instance(p, c, alpha),
                    None => *c,
                }
            })
            .collect()
    }

    #[test]
    fn parallel_sprite_interpolation_matches_sequential_bit_exact() {
        let tex = "c".repeat(64);
        let n = 8_192u32;
        let alpha = 0.375f32;

        // 1. Fast path A: strictly ascending 1:1 non-zero IDs (N >= 4,096) + buffer reuse.
        let prev_a: Vec<SpriteInstance2d> = (1..=n)
            .map(|id| SpriteInstance2d {
                id,
                position: [id as f32 * 0.25, -(id as f32) * 0.5, (id % 17) as f32],
                rotation: if id % 3 == 0 {
                    3.0
                } else {
                    (id % 7) as f32 * 0.3
                },
                ..Default::default()
            })
            .collect();
        let curr_a: Vec<SpriteInstance2d> = (1..=n)
            .map(|id| SpriteInstance2d {
                id,
                position: [
                    id as f32 * 0.25 + 1.75,
                    -(id as f32) * 0.5 + 3.25,
                    (id % 17) as f32 + 0.5,
                ],
                rotation: if id % 3 == 0 {
                    -3.0
                } else {
                    (id % 7) as f32 * 0.3 + 0.15
                },
                ..Default::default()
            })
            .collect();
        let expected_a = sequential_oracle_batch(&prev_a, &curr_a, alpha);
        let prev_batches_a = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: prev_a.clone(),
                ..Default::default()
            }],
        };
        let curr_batches_a = SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: curr_a.clone(),
                ..Default::default()
            }],
        };
        let mut out = SpriteBatches2d::default();
        interpolate_sprite_batches_validated_into(
            &prev_batches_a,
            &curr_batches_a,
            alpha,
            &mut out,
        )
        .unwrap();
        assert_instances_bit_exact(&out.batches[0].instances, &expected_a);

        // Second call reuses existing allocation pointer without reallocating.
        let ptr_before = out.batches[0].instances.as_ptr();
        interpolate_sprite_batches_validated_into(
            &prev_batches_a,
            &curr_batches_a,
            alpha,
            &mut out,
        )
        .unwrap();
        assert_eq!(out.batches[0].instances.as_ptr(), ptr_before);
        assert_instances_bit_exact(&out.batches[0].instances, &expected_a);

        // 2. Fast path A (all-zero IDs, positional).
        let prev_zero: Vec<SpriteInstance2d> = prev_a
            .iter()
            .map(|inst| SpriteInstance2d { id: 0, ..*inst })
            .collect();
        let curr_zero: Vec<SpriteInstance2d> = curr_a
            .iter()
            .map(|inst| SpriteInstance2d { id: 0, ..*inst })
            .collect();
        let expected_zero = sequential_oracle_batch(&prev_zero, &curr_zero, alpha);
        let mut out_zero = Vec::new();
        interpolate_batch_instances_into(&prev_zero, &curr_zero, alpha, &mut out_zero);
        assert_instances_bit_exact(&out_zero, &expected_zero);

        // 3. Fast path B: strictly ascending non-zero IDs with despawns & spawns.
        let prev_b: Vec<SpriteInstance2d> = prev_a
            .iter()
            .copied()
            .filter(|inst| inst.id % 5 != 0)
            .collect();
        let curr_b: Vec<SpriteInstance2d> = curr_a
            .iter()
            .copied()
            .filter(|inst| inst.id % 7 != 0)
            .collect();
        let expected_b = sequential_oracle_batch(&prev_b, &curr_b, alpha);
        let mut out_b = Vec::new();
        interpolate_batch_instances_into(&prev_b, &curr_b, alpha, &mut out_b);
        assert_instances_bit_exact(&out_b, &expected_b);

        // 4. General fallback: reversed/unsorted + duplicate + zero IDs.
        let mut prev_c = prev_a;
        prev_c[100].id = 0;
        prev_c[200].id = prev_c[201].id;
        let mut curr_c = curr_a;
        curr_c[100].id = 0;
        curr_c.reverse();
        let expected_c = sequential_oracle_batch(&prev_c, &curr_c, alpha);
        let mut out_c = Vec::new();
        interpolate_batch_instances_into(&prev_c, &curr_c, alpha, &mut out_c);
        assert_instances_bit_exact(&out_c, &expected_c);

        // 5. Multi-batch path (8 batches x 600 instances = 4,800 >= 4,096).
        let mut multi_prev = SpriteBatches2d::default();
        let mut multi_curr = SpriteBatches2d::default();
        let mut multi_expected = Vec::new();
        for layer in 0..8i32 {
            let p: Vec<SpriteInstance2d> = (1..=600u32)
                .map(|id| SpriteInstance2d {
                    id,
                    position: [id as f32, layer as f32, 0.0],
                    rotation: 0.1 * layer as f32,
                    ..Default::default()
                })
                .collect();
            let c: Vec<SpriteInstance2d> = (1..=600u32)
                .map(|id| SpriteInstance2d {
                    id,
                    position: [id as f32 + 2.0, layer as f32 - 1.0, 0.5],
                    rotation: 0.1 * layer as f32 + 0.5,
                    ..Default::default()
                })
                .collect();
            multi_expected.push(sequential_oracle_batch(&p, &c, alpha));
            multi_prev.batches.push(SpriteBatch2d {
                texture: tex.clone(),
                layer,
                instances: p,
                ..Default::default()
            });
            multi_curr.batches.push(SpriteBatch2d {
                texture: tex.clone(),
                layer,
                instances: c,
                ..Default::default()
            });
        }
        let mut multi_out = SpriteBatches2d::default();
        interpolate_sprite_batches_validated_into(&multi_prev, &multi_curr, alpha, &mut multi_out)
            .unwrap();
        assert_eq!(multi_out.batches.len(), 8);
        for (batch, expected) in multi_out.batches.iter().zip(multi_expected.iter()) {
            assert_instances_bit_exact(&batch.instances, expected);
        }
    }

    #[test]
    fn wave50_fused_parallel_boundary_violation_and_branchless_validate_parity() {
        let tex = "d".repeat(64);
        let alpha = 0.25f32;

        // 1. Branchless `SpriteInstance2d::validate` matches `validate_slow` across valid & invalid cases.
        let base = SpriteInstance2d::default();
        assert!(base.validate().is_ok());
        assert!(base.validate_slow().is_ok());

        let mut bad_cases = Vec::new();
        for mut inst in [base; 10] {
            let idx = bad_cases.len();
            match idx {
                0 => inst.position[0] = f32::NAN,
                1 => inst.position[2] = 100_001.0,
                2 => inst.rotation = -100_001.0,
                3 => inst.tint[0] = -0.1,
                4 => inst.tint[3] = 1.1,
                5 => inst.size[0] = 0.0,
                6 => inst.size[1] = 1001.0,
                7 => inst.anchor[1] = 1.5,
                8 => inst.uv_rect = [0.6, 0.0, 0.4, 1.0],
                _ => inst.uv_rect = [0.0, 0.5, 1.0, 0.5],
            }
            bad_cases.push(inst);
        }
        for inst in &bad_cases {
            assert_eq!(inst.validate(), inst.validate_slow());
            assert!(inst.validate().is_err());
        }

        // 2. Non-monotonic ID strictly across a parallel chunk boundary (511 -> 512) must
        // detect the boundary violation and match the sequential oracle bit-for-bit.
        let n = 2_500u32;
        let mut prev: Vec<SpriteInstance2d> = (1..=n)
            .map(|id| SpriteInstance2d {
                id,
                position: [id as f32, -(id as f32) * 0.25, 0.0],
                rotation: 0.2,
                ..Default::default()
            })
            .collect();
        let mut curr: Vec<SpriteInstance2d> = (1..=n)
            .map(|id| SpriteInstance2d {
                id,
                position: [id as f32 + 4.0, -(id as f32) * 0.25 + 1.0, 0.5],
                rotation: 0.6,
                ..Default::default()
            })
            .collect();
        prev.swap(511, 512);
        curr.swap(511, 512);
        let expected = sequential_oracle_batch(&prev, &curr, alpha);
        let mut out = SpriteBatches2d::default();
        interpolate_sprite_batches_validated_into(
            &SpriteBatches2d {
                batches: vec![SpriteBatch2d {
                    texture: tex.clone(),
                    instances: prev,
                    ..Default::default()
                }],
            },
            &SpriteBatches2d {
                batches: vec![SpriteBatch2d {
                    texture: tex.clone(),
                    instances: curr,
                    ..Default::default()
                }],
            },
            alpha,
            &mut out,
        )
        .unwrap();
        assert_instances_bit_exact(&out.batches[0].instances, &expected);

        // 3. Mixed zero + non-zero IDs across chunk boundaries must also fall back accurately.
        let prev_mixed: Vec<SpriteInstance2d> = (0..n)
            .map(|i| SpriteInstance2d {
                id: if i < 1_000 { 0 } else { i + 1 },
                position: [i as f32, 0.0, 0.0],
                ..Default::default()
            })
            .collect();
        let curr_mixed: Vec<SpriteInstance2d> = (0..n)
            .map(|i| SpriteInstance2d {
                id: if i < 1_000 { 0 } else { i + 1 },
                position: [i as f32 + 2.0, 1.0, 0.0],
                ..Default::default()
            })
            .collect();
        let expected_mixed = sequential_oracle_batch(&prev_mixed, &curr_mixed, alpha);
        interpolate_sprite_batches_validated_into(
            &SpriteBatches2d {
                batches: vec![SpriteBatch2d {
                    texture: tex.clone(),
                    instances: prev_mixed,
                    ..Default::default()
                }],
            },
            &SpriteBatches2d {
                batches: vec![SpriteBatch2d {
                    texture: tex,
                    instances: curr_mixed,
                    ..Default::default()
                }],
            },
            alpha,
            &mut out,
        )
        .unwrap();
        assert_instances_bit_exact(&out.batches[0].instances, &expected_mixed);
    }
}
