//! Wire-number validation, canonical hashing, live eligibility, and checked encoders.
use crate::*;

pub(crate) fn hash(value: &impl Serialize) -> Result<String, String> {
    canonical_hash(value)
}

/// Hash the semantic JSON value shared by native tools and JavaScript.
///
/// Object keys are sorted. Finite numbers use exact IEEE754 binary64 bits, so
/// integer 1 and floating 1.0 are equal, and signed zero is normalized because
/// JSON.stringify(-0) produces 0. No other floating-point bits are rounded.
/// Integers outside the JavaScript safe range must use decimal-string adapters.
/// This versioned encoding is a digest format, not JSON text serialization.
pub fn canonical_hash(value: &impl Serialize) -> Result<String, String> {
    canonical_hash::hash_streaming(value)
}

/// JSON is parsed by native tools and JavaScript. Large integers need explicit
/// decimal-string serde adapters instead of silently losing bits in browsers.
pub(crate) fn validate_wire_numbers(value: &Value) -> Result<(), String> {
    match value {
        Value::Number(number) => {
            const SAFE: u64 = 9_007_199_254_740_991;
            if number.as_u64().is_some_and(|v| v > SAFE)
                || number.as_i64().is_some_and(|v| v < -(SAFE as i64))
                || number.as_f64().is_some_and(|v| v.abs() > SAFE as f64)
            {
                return Err(
                    "Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
                        .into(),
                );
            }
        }
        Value::Array(values) => {
            for value in values {
                validate_wire_numbers(value)?;
            }
        }
        Value::Object(values) => {
            for value in values.values() {
                validate_wire_numbers(value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn transform_runtime_eligible(t: &Transform) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    t.translation
        .iter()
        .chain(&t.rotation)
        .chain(&t.scale)
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

pub(crate) fn validate_live_transform(
    t: &Transform,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !transform_runtime_eligible(t) {
        return None;
    }
    let mut diagnostics = Vec::new();
    engine_model::validate_transform_fields(
        [
            f64::from(t.translation[0]),
            f64::from(t.translation[1]),
            f64::from(t.translation[2]),
        ],
        [
            f64::from(t.rotation[0]),
            f64::from(t.rotation[1]),
            f64::from(t.rotation[2]),
            f64::from(t.rotation[3]),
        ],
        [
            f64::from(t.scale[0]),
            f64::from(t.scale[1]),
            f64::from(t.scale[2]),
        ],
        path,
        &mut diagnostics,
    );
    Some(diagnostics)
}

pub(crate) fn shape_runtime_eligible(s: &Shape) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    matches!(
        s.kind.as_str(),
        "box" | "sphere" | "capsule" | "cylinder" | "ring"
    ) && s
        .color
        .iter()
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

pub(crate) fn validate_live_shape(s: &Shape, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    if !shape_runtime_eligible(s) {
        return None;
    }
    let mut diagnostics = Vec::new();
    engine_model::validate_shape_color(
        [
            f64::from(s.color[0]),
            f64::from(s.color[1]),
            f64::from(s.color[2]),
        ],
        path,
        &mut diagnostics,
    );
    Some(diagnostics)
}

pub(crate) fn body_runtime_eligible(b: &Body) -> bool {
    matches!(b.kind.as_str(), "static" | "dynamic")
}

pub(crate) fn validate_live_body(b: &Body, _path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    body_runtime_eligible(b).then(Vec::new)
}

pub(crate) fn sprite_runtime_eligible(s: &Sprite) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let Sprite {
        texture: _,
        size,
        anchor,
        uv_rect,
        flip_x: _,
        flip_y: _,
        tint,
        layer: _,
        filter: _,
        orientation: _,
        pixel_scale: _,
        depth: _,
        alpha: _,
        outline_ids: _,
        blend: _,
    } = s;
    size.iter()
        .chain(anchor)
        .chain(uv_rect)
        .chain(tint)
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

pub(crate) fn validate_live_sprite(
    s: &Sprite,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !sprite_runtime_eligible(s) {
        return None;
    }
    Some(
        engine_model::validate_sprite_fields(
            &s.texture,
            &s.tint,
            s.layer,
            &s.filter,
            s.pixel_scale,
            &s.size,
            &s.anchor,
            &s.uv_rect,
        )
        .err()
        .map(|error| {
            vec![engine_model::Diagnostic::new(
                "invalid_component",
                path,
                error,
            )]
        })
        .unwrap_or_default(),
    )
}

pub(crate) fn validate_live_sprite_assets(
    s: &Sprite,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    engine_model::validate_sprite_texture_asset_ref(&s.texture, visits, references)
}

pub(crate) fn surface_runtime_eligible(s: &Surface) -> bool {
    s.0.parameters
        .values()
        .all(|value| validate_wire_numbers(value).is_ok())
}

pub(crate) fn validate_live_surface(
    s: &Surface,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !surface_runtime_eligible(s) {
        return None;
    }
    Some(
        s.0.validate()
            .err()
            .map(|error| {
                vec![engine_model::Diagnostic::new(
                    "invalid_component",
                    path,
                    error,
                )]
            })
            .unwrap_or_default(),
    )
}

pub(crate) fn validate_live_surface_assets(
    s: &Surface,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    engine_model::validate_required_field_asset_ref("/program", &s.0.program, visits, references)
}

pub(crate) fn tilemap_runtime_eligible(t: &Tilemap) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    t.tint
        .iter()
        .chain(t.tile_size.iter())
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

pub(crate) fn validate_live_tilemap(
    t: &Tilemap,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !tilemap_runtime_eligible(t) {
        return None;
    }
    Some(
        engine_model::validate_tilemap_fields(
            &t.texture,
            &t.tint,
            t.layer,
            &t.filter,
            &t.tile_size,
            t.atlas_columns,
            t.atlas_rows,
            t.columns,
            &t.tiles,
        )
        .err()
        .map(|error| {
            vec![engine_model::Diagnostic::new(
                "invalid_component",
                path,
                error,
            )]
        })
        .unwrap_or_default(),
    )
}

pub(crate) fn validate_live_tilemap_assets(
    t: &Tilemap,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    engine_model::validate_sprite_texture_asset_ref(&t.texture, visits, references)
}

pub(crate) fn camera2d_runtime_eligible(c: &Camera2d) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    std::iter::once(&c.height)
        .chain(std::iter::once(&c.minimum_width))
        .chain(c.viewport_insets.iter())
        .chain(c.offset.iter())
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

pub(crate) fn validate_live_camera2d(
    c: &Camera2d,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !camera2d_runtime_eligible(c) {
        return None;
    }
    Some(
        engine_model::validate_camera2d_fields(
            c.height,
            c.minimum_width,
            &c.viewport_insets,
            &c.offset,
        )
        .err()
        .map(|error| {
            vec![engine_model::Diagnostic::new(
                "invalid_component",
                path,
                error,
            )]
        })
        .unwrap_or_default(),
    )
}

pub(crate) fn previous_actions_hash_eligible(value: &PreviousActions) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    value
        .actions
        .values()
        .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
}

pub(crate) fn sprite_batches_hash_eligible(value: &SpriteBatches2d) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    value.batches.iter().all(|batch| {
        batch.instances.iter().all(|inst| {
            inst.position
                .iter()
                .chain(std::iter::once(&inst.rotation))
                .chain(inst.size.iter())
                .chain(inst.anchor.iter())
                .chain(inst.uv_rect.iter())
                .chain(inst.tint.iter())
                .all(|v| v.is_finite() && f64::from(*v).abs() <= SAFE)
        })
    })
}

#[doc(hidden)]
#[inline]
pub fn f32_to_json_checked(v: f32, name: &str) -> Result<Value, String> {
    let f = f64::from(v);
    if let Some(n) = serde_json::Number::from_f64(f) {
        if f.abs() > 9_007_199_254_740_991.0 {
            return Err(format!(
                "Component {name}: Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
            ));
        }
        Ok(Value::Number(n))
    } else {
        Ok(Value::Null)
    }
}

#[doc(hidden)]
#[inline]
pub fn u64_to_json_checked(v: u64, name: &str) -> Result<Value, String> {
    if v > 9_007_199_254_740_991 {
        return Err(format!(
            "Component {name}: Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
        ));
    }
    Ok(Value::Number(v.into()))
}

pub(crate) fn encode_transform_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(t) = world.get::<Transform>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert(
        "translation".into(),
        Value::Array(vec![
            f32_to_json_checked(t.translation[0], name)?,
            f32_to_json_checked(t.translation[1], name)?,
            f32_to_json_checked(t.translation[2], name)?,
        ]),
    );
    map.insert(
        "rotation".into(),
        Value::Array(vec![
            f32_to_json_checked(t.rotation[0], name)?,
            f32_to_json_checked(t.rotation[1], name)?,
            f32_to_json_checked(t.rotation[2], name)?,
            f32_to_json_checked(t.rotation[3], name)?,
        ]),
    );
    map.insert(
        "scale".into(),
        Value::Array(vec![
            f32_to_json_checked(t.scale[0], name)?,
            f32_to_json_checked(t.scale[1], name)?,
            f32_to_json_checked(t.scale[2], name)?,
        ]),
    );
    Ok(Some(Value::Object(map)))
}

pub(crate) fn encode_shape_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(s) = world.get::<Shape>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("kind".into(), Value::String(s.kind.clone()));
    map.insert(
        "color".into(),
        Value::Array(vec![
            f32_to_json_checked(s.color[0], name)?,
            f32_to_json_checked(s.color[1], name)?,
            f32_to_json_checked(s.color[2], name)?,
        ]),
    );
    Ok(Some(Value::Object(map)))
}

pub(crate) fn encode_body_checked(
    world: &EcsWorld,
    entity: Entity,
    _name: &str,
) -> Result<Option<Value>, String> {
    let Some(b) = world.get::<Body>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("kind".into(), Value::String(b.kind.clone()));
    map.insert("solid".into(), Value::Bool(b.solid));
    Ok(Some(Value::Object(map)))
}

pub(crate) fn encode_presentation_checked(
    world: &EcsWorld,
    entity: Entity,
    _name: &str,
) -> Result<Option<Value>, String> {
    let Some(p) = world.get::<Presentation>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("active".into(), Value::Bool(p.active));
    map.insert("role".into(), Value::String(p.role.clone()));
    Ok(Some(Value::Object(map)))
}

pub(crate) fn encode_mesh_checked(
    world: &EcsWorld,
    entity: Entity,
    _name: &str,
) -> Result<Option<Value>, String> {
    let Some(m) = world.get::<Mesh>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("asset".into(), Value::String(m.asset.clone()));
    if let Some(node_index) = m.node_index {
        map.insert("node_index".into(), Value::Number(node_index.into()));
    }
    Ok(Some(Value::Object(map)))
}

pub(crate) fn encode_sprite_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(s) = world.get::<Sprite>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("texture".into(), Value::String(s.texture.clone()));
    map.insert(
        "size".into(),
        Value::Array(vec![
            f32_to_json_checked(s.size[0], name)?,
            f32_to_json_checked(s.size[1], name)?,
        ]),
    );
    map.insert(
        "anchor".into(),
        Value::Array(vec![
            f32_to_json_checked(s.anchor[0], name)?,
            f32_to_json_checked(s.anchor[1], name)?,
        ]),
    );
    map.insert(
        "uv_rect".into(),
        Value::Array(vec![
            f32_to_json_checked(s.uv_rect[0], name)?,
            f32_to_json_checked(s.uv_rect[1], name)?,
            f32_to_json_checked(s.uv_rect[2], name)?,
            f32_to_json_checked(s.uv_rect[3], name)?,
        ]),
    );
    map.insert("flip_x".into(), Value::Bool(s.flip_x));
    map.insert("flip_y".into(), Value::Bool(s.flip_y));
    map.insert(
        "tint".into(),
        Value::Array(vec![
            f32_to_json_checked(s.tint[0], name)?,
            f32_to_json_checked(s.tint[1], name)?,
            f32_to_json_checked(s.tint[2], name)?,
            f32_to_json_checked(s.tint[3], name)?,
        ]),
    );
    map.insert("layer".into(), Value::Number(s.layer.into()));
    map.insert("filter".into(), Value::String(s.filter.clone()));
    if !s.orientation.is_default() {
        map.insert("orientation".into(), Value::String("camera_plane".into()));
    }
    if s.pixel_scale {
        map.insert("pixel_scale".into(), Value::Bool(true));
    }
    if !s.depth.is_default() {
        map.insert("depth".into(), Value::String("pivot".into()));
    }
    if !s.alpha.is_default() {
        map.insert("alpha".into(), Value::String("cutout".into()));
    }
    if !s.outline_ids {
        map.insert("outline_ids".into(), Value::Bool(false));
    }
    if !s.blend.is_default() {
        map.insert("blend".into(), Value::String("additive".into()));
    }
    Ok(Some(Value::Object(map)))
}

pub(crate) fn encode_tilemap_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(t) = world.get::<Tilemap>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("texture".into(), Value::String(t.texture.clone()));
    map.insert(
        "tile_size".into(),
        Value::Array(vec![
            f32_to_json_checked(t.tile_size[0], name)?,
            f32_to_json_checked(t.tile_size[1], name)?,
        ]),
    );
    map.insert(
        "atlas_columns".into(),
        Value::Number(t.atlas_columns.into()),
    );
    map.insert("atlas_rows".into(), Value::Number(t.atlas_rows.into()));
    map.insert("columns".into(), Value::Number(t.columns.into()));
    let mut tiles = Vec::with_capacity(t.tiles.len());
    for &cell in &t.tiles {
        tiles.push(match cell {
            Some(index) => Value::Number(index.into()),
            None => Value::Null,
        });
    }
    map.insert("tiles".into(), Value::Array(tiles));
    map.insert(
        "tint".into(),
        Value::Array(vec![
            f32_to_json_checked(t.tint[0], name)?,
            f32_to_json_checked(t.tint[1], name)?,
            f32_to_json_checked(t.tint[2], name)?,
            f32_to_json_checked(t.tint[3], name)?,
        ]),
    );
    map.insert("layer".into(), Value::Number(t.layer.into()));
    map.insert("filter".into(), Value::String(t.filter.clone()));
    Ok(Some(Value::Object(map)))
}

pub(crate) fn encode_camera2d_checked(
    world: &EcsWorld,
    entity: Entity,
    name: &str,
) -> Result<Option<Value>, String> {
    let Some(c) = world.get::<Camera2d>(entity) else {
        return Ok(None);
    };
    let mut map = serde_json::Map::new();
    map.insert("height".into(), f32_to_json_checked(c.height, name)?);
    map.insert(
        "minimum_width".into(),
        f32_to_json_checked(c.minimum_width, name)?,
    );
    map.insert(
        "viewport_insets".into(),
        Value::Array(vec![
            f32_to_json_checked(c.viewport_insets[0], name)?,
            f32_to_json_checked(c.viewport_insets[1], name)?,
            f32_to_json_checked(c.viewport_insets[2], name)?,
            f32_to_json_checked(c.viewport_insets[3], name)?,
        ]),
    );
    if c.offset[0] != 0. || c.offset[1] != 0. {
        map.insert(
            "offset".into(),
            Value::Array(vec![
                f32_to_json_checked(c.offset[0], name)?,
                f32_to_json_checked(c.offset[1], name)?,
            ]),
        );
    }
    Ok(Some(Value::Object(map)))
}

#[inline]
fn resource_f32_to_json_checked(v: f32, name: &str) -> Result<Value, String> {
    let f = f64::from(v);
    let Some(n) = serde_json::Number::from_f64(f) else {
        return Err(format!("Resource {name}: non-finite floating-point value"));
    };
    if f.abs() > 9_007_199_254_740_991.0 {
        return Err(format!(
            "Resource {name}: Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
        ));
    }
    Ok(Value::Number(n))
}

#[inline]
fn resource_u64_to_json_checked(v: u64, name: &str) -> Result<Value, String> {
    if v > 9_007_199_254_740_991 {
        return Err(format!(
            "Resource {name}: Integer exceeds JavaScript safe range; use a decimal-string serde adapter"
        ));
    }
    Ok(Value::Number(v.into()))
}

pub(crate) fn encode_entity_lifecycle_checked(
    resource: &dyn Any,
    name: &str,
) -> Result<Value, String> {
    let lifecycle = resource
        .downcast_ref::<entity_lifecycle::EntityLifecycle>()
        .ok_or("Resource type mismatch")?;
    let mut map = serde_json::Map::new();
    map.insert(
        "serial".into(),
        resource_u64_to_json_checked(lifecycle.serial, name)?,
    );
    let mut gens = serde_json::Map::new();
    for (id, &generation) in &lifecycle.generations {
        gens.insert(id.clone(), resource_u64_to_json_checked(generation, name)?);
    }
    map.insert("generations".into(), Value::Object(gens));
    Ok(Value::Object(map))
}

pub(crate) fn encode_previous_actions_checked(
    resource: &dyn Any,
    name: &str,
) -> Result<Value, String> {
    let prev = resource
        .downcast_ref::<PreviousActions>()
        .ok_or("Resource type mismatch")?;
    let mut map = serde_json::Map::new();
    if !prev.actions.is_empty() {
        let mut actions = serde_json::Map::new();
        for (action, &value) in &prev.actions {
            actions.insert(action.clone(), resource_f32_to_json_checked(value, name)?);
        }
        map.insert("actions".into(), Value::Object(actions));
    }
    Ok(Value::Object(map))
}

pub(crate) fn encode_sprite_batches_checked(
    resource: &dyn Any,
    name: &str,
) -> Result<Value, String> {
    let batches = resource
        .downcast_ref::<SpriteBatches2d>()
        .ok_or("Resource type mismatch")?;
    let mut root = serde_json::Map::new();
    if !batches.batches.is_empty() {
        let mut out_batches = Vec::with_capacity(batches.batches.len());
        for batch in &batches.batches {
            let mut bmap = serde_json::Map::new();
            bmap.insert("texture".into(), Value::String(batch.texture.clone()));
            bmap.insert("filter".into(), Value::String(batch.filter.clone()));
            bmap.insert("layer".into(), Value::Number(batch.layer.into()));
            if !batch.blend.is_default() {
                bmap.insert("blend".into(), Value::String("additive".into()));
            }
            let mut out_instances = Vec::with_capacity(batch.instances.len());
            for inst in &batch.instances {
                let mut imap = serde_json::Map::new();
                if inst.id != 0 {
                    imap.insert("id".into(), Value::Number(inst.id.into()));
                }
                imap.insert(
                    "position".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.position[0], name)?,
                        resource_f32_to_json_checked(inst.position[1], name)?,
                        resource_f32_to_json_checked(inst.position[2], name)?,
                    ]),
                );
                if inst.rotation != 0. {
                    imap.insert(
                        "rotation".into(),
                        resource_f32_to_json_checked(inst.rotation, name)?,
                    );
                }
                imap.insert(
                    "size".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.size[0], name)?,
                        resource_f32_to_json_checked(inst.size[1], name)?,
                    ]),
                );
                imap.insert(
                    "anchor".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.anchor[0], name)?,
                        resource_f32_to_json_checked(inst.anchor[1], name)?,
                    ]),
                );
                imap.insert(
                    "uv_rect".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.uv_rect[0], name)?,
                        resource_f32_to_json_checked(inst.uv_rect[1], name)?,
                        resource_f32_to_json_checked(inst.uv_rect[2], name)?,
                        resource_f32_to_json_checked(inst.uv_rect[3], name)?,
                    ]),
                );
                imap.insert(
                    "tint".into(),
                    Value::Array(vec![
                        resource_f32_to_json_checked(inst.tint[0], name)?,
                        resource_f32_to_json_checked(inst.tint[1], name)?,
                        resource_f32_to_json_checked(inst.tint[2], name)?,
                        resource_f32_to_json_checked(inst.tint[3], name)?,
                    ]),
                );
                if inst.flip_x {
                    imap.insert("flip_x".into(), Value::Bool(true));
                }
                if inst.flip_y {
                    imap.insert("flip_y".into(), Value::Bool(true));
                }
                out_instances.push(Value::Object(imap));
            }
            bmap.insert("instances".into(), Value::Array(out_instances));
            out_batches.push(Value::Object(bmap));
        }
        root.insert("batches".into(), Value::Array(out_batches));
    }
    Ok(Value::Object(root))
}
