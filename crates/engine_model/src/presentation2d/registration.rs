use super::{
    Camera2d, MAX_2D_QUADS, MAX_TILE_CELLS, Sprite, Tilemap, center_anchor, full_uv, unit_size,
    validate_camera2d_fields, validate_common, validate_sprite_geometry, white,
};
use serde::Deserialize;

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

pub(crate) fn register(registry: &mut crate::ComponentRegistry) {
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
