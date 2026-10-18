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

pub(super) fn register(registry: &mut crate::ComponentRegistry) {
    use serde_json::json;
    registry.register::<Camera2d>("engine.camera2d@1",json!({
        "requires":[crate::TRANSFORM],
        "description":"Authored flat XY camera. Height and minimum_width fit inside the viewport after reserved top/right/bottom/left CSS pixels; world translation appears at that area's center. At most one active camera; engine.presentation@1.active=false disables it.",
        "fields":{"height":{"type":"number","minimum":0.1,"maximum":4000},"minimum_width":{"type":"number","minimum":0,"maximum":4000,"default":0},"viewport_insets":{"type":"number_array","length":4,"minimum":0,"maximum":4096,"default":[0,0,0,0]}}
    }),|camera| {
        if camera.height.is_finite() && (0.1..=4000.).contains(&camera.height)
            && camera.minimum_width.is_finite() && (0.0..=4000.).contains(&camera.minimum_width)
            && camera.viewport_insets.iter().all(|v|v.is_finite() && (0.0..=4096.).contains(v)) { Ok(()) }
        else {Err("2D camera height must be within [0.1,4000], minimum_width within [0,4000], and viewport_insets within [0,4096] CSS pixels".into())}
    }).expect("unique 2D camera registration");
    let common = json!({
        "texture":{"type":"string","format":"sha256","asset_kind":"texture"},
        "tint":{"type":"number_array","length":4,"minimum":0,"maximum":1,"default":[1,1,1,1]},
        "layer":{"type":"integer","minimum":-32768,"maximum":32767,"default":0},
        "filter":{"enum":["nearest","linear"],"default":"nearest"}
    });
    let mut sprite = common.clone();
    sprite["size"] =
        json!({"type":"number_array","length":2,"minimum":0.001,"maximum":1000,"default":[1,1]});
    sprite["anchor"] =
        json!({"type":"number_array","length":2,"minimum":0,"maximum":1,"default":[0.5,0.5]});
    sprite["uv_rect"] =
        json!({"type":"number_array","length":4,"minimum":0,"maximum":1,"default":[0,0,1,1]});
    sprite["flip_x"] = json!({"type":"boolean","default":false});
    sprite["flip_y"] = json!({"type":"boolean","default":false});
    registry.register::<Sprite>("engine.sprite@1", json!({
        "requires":[crate::TRANSFORM], "description":"Transparent XY sprite, unlit unless engine.light2d_receiver@1 is attached. Anchor is measured from bottom-left; UV bounds from image top-left. Painter order: layer, world Z, entity UUID. Nearest by default; linear clamps to atlas frame edges without mip bleeding.", "fields":sprite
    }), Sprite::validate).expect("unique sprite registration");
    let mut tilemap = common;
    tilemap["tile_size"] = json!({"type":"number_array","length":2,"minimum":0.001,"maximum":1000});
    for field in ["atlas_columns", "atlas_rows", "columns"] {
        tilemap[field] = json!({"type":"integer","minimum":1,"maximum":256});
    }
    tilemap["tiles"] = json!({"type":"array","max_length":MAX_TILE_CELLS,"items":"atlas frame index or null; row major"});
    registry.register::<Tilemap>("engine.tilemap@1", json!({
        "requires":[crate::TRANSFORM], "description":"Row-major atlas tilemap. Local top-left outer corner is (0,0); columns advance +X, rows -Y. Empty cells are null. Tilemap cells share the entity layer and batch with adjacent equal-texture sprites.", "fields":tilemap
    }), Tilemap::validate).expect("unique tilemap registration");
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
