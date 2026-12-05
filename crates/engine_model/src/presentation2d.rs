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
default_check!(SpriteOrientation, SpriteDepth, SpriteAlpha);
fn is_false(value: &bool) -> bool {
    !*value
}
fn is_true(value: &bool) -> bool {
    *value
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
const MAX_TILE_CELLS: usize = 16_384;

fn validate_common(texture: &str, tint: &[f32; 4], layer: i32, filter: &str) -> Result<(), String> {
    if texture.len() != 64
        || !texture
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("Texture must be a lowercase SHA256 content ID".into());
    }
    if tint
        .iter()
        .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
    {
        return Err("Tint must contain four finite linear RGBA channels in [0,1]".into());
    }
    if !(-32768..=32767).contains(&layer) || !matches!(filter, "nearest" | "linear") {
        return Err("Layer must fit signed16-bit; filter must be nearest or linear".into());
    }
    Ok(())
}
fn validate_size(size: &[f32; 2]) -> Result<(), String> {
    if size
        .iter()
        .any(|v| !v.is_finite() || !(0.001..=1000.).contains(v))
    {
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
pub fn validate_sprite_geometry(
    size: &[f32; 2],
    anchor: &[f32; 2],
    uv_rect: &[f32; 4],
) -> Result<(), String> {
    validate_size(size)?;
    if anchor
        .iter()
        .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
    {
        return Err("Sprite anchor must be within [0,1]".into());
    }
    if uv_rect
        .iter()
        .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
        || uv_rect[0] >= uv_rect[2]
        || uv_rect[1] >= uv_rect[3]
    {
        return Err(
            "UV rectangle must be [left,top,right,bottom] within [0,1] with positive area".into(),
        );
    }
    Ok(())
}

impl Tilemap {
    pub fn validate(&self) -> Result<(), String> {
        validate_common(&self.texture, &self.tint, self.layer, &self.filter)?;
        validate_size(&self.tile_size)?;
        if !(1..=256).contains(&self.atlas_columns)
            || !(1..=256).contains(&self.atlas_rows)
            || !(1..=256).contains(&self.columns)
            || self.tiles.is_empty()
            || self.tiles.len() > MAX_TILE_CELLS
            || !self.tiles.len().is_multiple_of(self.columns as usize)
        {
            return Err(
                "Tilemap needs a 1..256 atlas and column count, complete rows, and 1..16,384 cells"
                    .into(),
            );
        }
        let frames = self.atlas_columns * self.atlas_rows;
        if self.tiles.iter().flatten().any(|&tile| tile >= frames) {
            return Err("Tile index exceeds the atlas; use null for an empty cell".into());
        }
        Ok(())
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
                r#"{"requires":["engine.transform3d@1"],"description":"Authored flat XY camera. Height and minimum_width fit inside the viewport after reserved top/right/bottom/left CSS pixels; world translation appears at that area's center. At most one active camera; engine.presentation@1.active=false disables it.","fields":{"height":{"type":"number","minimum":0.1,"maximum":4000},"minimum_width":{"type":"number","minimum":0,"maximum":4000,"default":0},"viewport_insets":{"type":"number_array","length":4,"minimum":0,"maximum":4096,"default":[0,0,0,0]}}}"#,
            ),
            |camera| {
                if camera.height.is_finite()
                    && (0.1..=4000.).contains(&camera.height)
                    && camera.minimum_width.is_finite()
                    && (0.0..=4000.).contains(&camera.minimum_width)
                    && camera
                        .viewport_insets
                        .iter()
                        .all(|v| v.is_finite() && (0.0..=4096.).contains(v))
                {
                    Ok(())
                } else {
                    Err("2D camera height must be within [0.1,4000], minimum_width within [0,4000], and viewport_insets within [0,4096] CSS pixels".into())
                }
            },
        )
        .expect("unique 2D camera registration");
    registry
        .register::<Sprite>(
            "engine.sprite@1",
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"description":"Transparent XY sprite, unlit unless engine.light2d_receiver@1 is attached. Anchor is measured from bottom-left; UV bounds from image top-left. Painter order: layer, world Z, entity UUID. Nearest by default; linear clamps to atlas frame edges without mip bleeding. Pixel sprites in 3D: orientation camera_plane faces the primary camera; pixel_scale (pixel mode only, nearest filtering) sizes the quad to its frame pixels; depth pivot gives every fragment the entity pivot's depth; alpha cutout draws in the opaque pass with depth write (threshold 0.5) and outline_ids false opts out of the outline id buffer. In orthographic pixel mode the quad's corner snaps to the internal grid. camera_plane cannot combine with engine.light2d_receiver@1.","fields":{"texture":{"type":"string","format":"sha256","asset_kind":"texture"},"tint":{"type":"number_array","length":4,"minimum":0,"maximum":1,"default":[1,1,1,1]},"layer":{"type":"integer","minimum":-32768,"maximum":32767,"default":0},"filter":{"enum":["nearest","linear"],"default":"nearest"},"size":{"type":"number_array","length":2,"minimum":0.001,"maximum":1000,"default":[1,1]},"anchor":{"type":"number_array","length":2,"minimum":0,"maximum":1,"default":[0.5,0.5]},"uv_rect":{"type":"number_array","length":4,"minimum":0,"maximum":1,"default":[0,0,1,1]},"flip_x":{"type":"boolean","default":false},"flip_y":{"type":"boolean","default":false},"orientation":{"enum":["xy","camera_plane"],"default":"xy"},"pixel_scale":{"type":"boolean","default":false},"depth":{"enum":["quad","pivot"],"default":"quad"},"alpha":{"enum":["blend","cutout"],"default":"blend"},"outline_ids":{"type":"boolean","default":true}}}"#,
            ),
            Sprite::validate,
        )
        .expect("unique sprite registration");
    registry.set_borrowed_validator("engine.sprite@1", validate_sprite_borrowed);
    registry
        .register::<Tilemap>(
            "engine.tilemap@1",
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"description":"Row-major atlas tilemap. Local top-left outer corner is (0,0); columns advance +X, rows -Y. Empty cells are null. Tilemap cells share the entity layer and batch with adjacent equal-texture sprites.","fields":{"texture":{"type":"string","format":"sha256","asset_kind":"texture"},"tint":{"type":"number_array","length":4,"minimum":0,"maximum":1,"default":[1,1,1,1]},"layer":{"type":"integer","minimum":-32768,"maximum":32767,"default":0},"filter":{"enum":["nearest","linear"],"default":"nearest"},"tile_size":{"type":"number_array","length":2,"minimum":0.001,"maximum":1000},"atlas_columns":{"type":"integer","minimum":1,"maximum":256},"atlas_rows":{"type":"integer","minimum":1,"maximum":256},"columns":{"type":"integer","minimum":1,"maximum":256},"tiles":{"type":"array","max_length":16384,"items":"atlas frame index or null; row major"}}}"#,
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
}
