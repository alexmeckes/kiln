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
        engine_model::validate_sprite_fields(engine_model::SpriteFieldValues {
            texture: &s.texture,
            tint: &s.tint,
            layer: s.layer,
            filter: &s.filter,
            pixel_scale: s.pixel_scale,
            size: &s.size,
            anchor: &s.anchor,
            uv_rect: &s.uv_rect,
        })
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
        engine_model::validate_tilemap_fields(engine_model::TilemapFieldValues {
            texture: &t.texture,
            tint: &t.tint,
            layer: t.layer,
            filter: &t.filter,
            tile_size: &t.tile_size,
            atlas_columns: t.atlas_columns,
            atlas_rows: t.atlas_rows,
            columns: t.columns,
            tiles: &t.tiles,
        })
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

#[inline]
fn f32_wire_safe(v: f32) -> bool {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    v.is_finite() && f64::from(v).abs() <= SAFE
}

#[inline]
fn material_f32_in(v: f32, low: f64, high: f64) -> bool {
    let f = f64::from(v);
    f.is_finite() && (low..=high).contains(&f)
}

pub(crate) fn material_runtime_eligible(m: &Material) -> bool {
    let Material {
        shading: _,
        toon,
        outline,
        color_texture: _,
        color,
        roughness,
        metallic,
        opacity,
        alpha_mode: _,
        alpha_cutoff,
        normal_texture: _,
        normal_scale,
        metallic_roughness_texture: _,
        emissive,
        emissive_texture: _,
        double_sided: _,
        use_vertex_color: _,
        occlusion_texture: _,
        occlusion_strength,
        clearcoat,
        clearcoat_roughness,
        sheen,
        sheen_roughness,
        rim,
        translucency,
        transmission,
        ior,
        uv_scroll,
        texture_transforms,
    } = m;
    if !color.iter().all(|&v| f32_wire_safe(v))
        || !emissive.iter().all(|&v| f32_wire_safe(v))
        || !uv_scroll.iter().all(|&v| f32_wire_safe(v))
        || !f32_wire_safe(*roughness)
        || !f32_wire_safe(*metallic)
        || !f32_wire_safe(*opacity)
        || !f32_wire_safe(*alpha_cutoff)
        || !f32_wire_safe(*normal_scale)
        || !f32_wire_safe(*occlusion_strength)
        || !f32_wire_safe(*clearcoat)
        || !f32_wire_safe(*clearcoat_roughness)
        || !f32_wire_safe(*sheen)
        || !f32_wire_safe(*sheen_roughness)
        || !f32_wire_safe(*rim)
        || !f32_wire_safe(*translucency)
        || !f32_wire_safe(*transmission)
        || !f32_wire_safe(*ior)
    {
        return false;
    }
    if *texture_transforms != engine_model::MaterialTextureTransforms::default() {
        for map in texture_transforms.maps() {
            if !map.offset.iter().all(|&v| f32_wire_safe(v))
                || !map.scale.iter().all(|&v| f32_wire_safe(v))
                || !f32_wire_safe(map.rotation)
            {
                return false;
            }
        }
    }
    if let Some(toon) = toon
        && (!toon.thresholds.iter().all(|&v| f32_wire_safe(v))
            || !f32_wire_safe(toon.light_scale)
            || !f32_wire_safe(toon.ambient_scale)
            || !f32_wire_safe(toon.dither)
            || toon
                .bands
                .as_ref()
                .is_some_and(|bands| !bands.iter().flatten().all(|&v| f32_wire_safe(v)))
            || toon.glint.as_ref().is_some_and(|g| {
                !f32_wire_safe(g.threshold)
                    || !f32_wire_safe(g.shininess)
                    || !g.color.iter().all(|&v| f32_wire_safe(v))
            }))
    {
        return false;
    }
    if let Some(outline) = outline
        && (!outline.color.iter().all(|&v| f32_wire_safe(v))
            || outline.strength.is_some_and(|v| !f32_wire_safe(v))
            || !f32_wire_safe(outline.crease))
    {
        return false;
    }
    true
}

pub(crate) fn validate_live_material(
    m: &Material,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !material_runtime_eligible(m) {
        return None;
    }
    let mut errors = Vec::new();
    if !m.color.iter().all(|&v| material_f32_in(v, 0., 1.)) {
        errors.push(engine_model::Diagnostic::new(
            "invalid_material_channel",
            format!("{path}/color"),
            "Expected three finite numbers in [0,1]",
        ));
    }
    if m.emissive != [0.; 3] && !m.emissive.iter().all(|&v| material_f32_in(v, 0., 100.)) {
        errors.push(engine_model::Diagnostic::new(
            "invalid_material_channel",
            format!("{path}/emissive"),
            "Expected three finite numbers in [0,100]",
        ));
    }
    for (name, value, maximum, required) in [
        ("roughness", m.roughness, 1., true),
        ("metallic", m.metallic, 1., true),
        ("opacity", m.opacity, 1., m.opacity != 1.),
        ("alpha_cutoff", m.alpha_cutoff, 1., m.alpha_cutoff != 0.5),
        ("normal_scale", m.normal_scale, 16., m.normal_scale != 1.),
        (
            "occlusion_strength",
            m.occlusion_strength,
            1.,
            m.occlusion_strength != 1.,
        ),
        ("clearcoat", m.clearcoat, 1., m.clearcoat != 0.),
        (
            "clearcoat_roughness",
            m.clearcoat_roughness,
            1.,
            m.clearcoat_roughness != 0.,
        ),
        ("sheen", m.sheen, 1., m.sheen != 0.),
        (
            "sheen_roughness",
            m.sheen_roughness,
            1.,
            m.sheen_roughness != 0.,
        ),
        ("rim", m.rim, 4., m.rim != 0.),
        ("translucency", m.translucency, 1., m.translucency != 0.),
        ("transmission", m.transmission, 1., m.transmission != 0.),
    ] {
        if required && !material_f32_in(value, 0., maximum) {
            errors.push(engine_model::Diagnostic::new(
                "invalid_material_channel",
                format!("{path}/{name}"),
                format!("Expected a finite number in [0,{maximum}]"),
            ));
        }
    }
    if m.ior != 1.5 && !material_f32_in(m.ior, 1., 2.5) {
        errors.push(engine_model::Diagnostic::new(
            "invalid_material_channel",
            format!("{path}/ior"),
            "Expected a finite number in [1,2.5]",
        ));
    }
    if m.uv_scroll != [0.; 2] && !m.uv_scroll.iter().all(|&v| material_f32_in(v, -100., 100.)) {
        errors.push(engine_model::Diagnostic::new(
            "invalid_material_channel",
            format!("{path}/uv_scroll"),
            "Expected two finite numbers in [-100,100]",
        ));
    }
    for (name, tex) in [
        ("color_texture", &m.color_texture),
        ("normal_texture", &m.normal_texture),
        ("metallic_roughness_texture", &m.metallic_roughness_texture),
        ("emissive_texture", &m.emissive_texture),
        ("occlusion_texture", &m.occlusion_texture),
    ] {
        if let Some(id) = tex
            && !engine_model::is_lowercase_sha256(id)
        {
            errors.push(engine_model::Diagnostic::new(
                "invalid_asset_reference",
                format!("{path}/{name}"),
                "Expected a lowercase SHA256 content ID or null",
            ));
        }
    }
    if let Some(toon) = &m.toon {
        if let Err(msg) = toon.validate() {
            errors.push(engine_model::Diagnostic::new(
                "invalid_toon",
                format!("{path}/toon"),
                msg,
            ));
        }
    } else if m.shading == engine_model::MaterialShading::Toon {
        errors.push(engine_model::Diagnostic::new(
            "invalid_toon",
            format!("{path}/toon"),
            "Toon shading requires a toon configuration",
        ));
    }
    if let Some(outline) = &m.outline
        && let Err(msg) = outline.validate()
    {
        errors.push(engine_model::Diagnostic::new(
            "invalid_outline",
            format!("{path}/outline"),
            msg,
        ));
    }
    if m.texture_transforms != engine_model::MaterialTextureTransforms::default() {
        let maps = m.texture_transforms.maps();
        let raw_numbers_valid = maps.iter().all(|map| {
            map.offset
                .iter()
                .all(|&v| material_f32_in(v, -10000., 10000.))
                && map
                    .scale
                    .iter()
                    .all(|&v| material_f32_in(v, -10000., 10000.))
                && material_f32_in(map.rotation, -10000., 10000.)
        });
        if !raw_numbers_valid {
            errors.push(engine_model::Diagnostic::new(
                "invalid_texture_transform",
                format!("{path}/texture_transforms"),
                "UV offset/scale/rotation must be finite authored numbers within +/-10000",
            ));
        }
        if let Err(message) = maps
            .iter()
            .try_for_each(engine_model::TextureTransform::validate)
        {
            errors.push(engine_model::Diagnostic::new(
                "invalid_texture_transform",
                format!("{path}/texture_transforms"),
                message,
            ));
        }
    }
    Some(errors)
}

#[inline]
fn validate_optional_field_asset_ref(
    field_path: &str,
    asset_id: Option<&str>,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    *visits += 1;
    if *visits > engine_model::MAX_ASSET_REFERENCE_VISITS {
        return Err(engine_model::Diagnostic::new(
            "asset_reference_limit",
            "",
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    let Some(id) = asset_id else {
        return Ok(());
    };
    *visits += 1;
    if *visits > engine_model::MAX_ASSET_REFERENCE_VISITS {
        return Err(engine_model::Diagnostic::new(
            "asset_reference_limit",
            field_path,
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    if !engine_model::is_lowercase_sha256(id) {
        return Err(engine_model::Diagnostic::new(
            "invalid_asset_id",
            field_path,
            "Declared asset reference must be a 64-character lowercase SHA256 content ID.",
        ));
    }
    *references += 1;
    if *references > engine_model::MAX_RESOLVED_ASSET_REFERENCES {
        return Err(engine_model::Diagnostic::new(
            "asset_reference_limit",
            field_path,
            "Asset resolution exceeds 4096 references per entity.",
        ));
    }
    Ok(())
}

pub(crate) fn validate_live_material_assets(
    m: &Material,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    // Exact sorted declaration order from `engine_model/src/registry.rs`.
    validate_optional_field_asset_ref(
        "/color_texture",
        m.color_texture.as_deref(),
        visits,
        references,
    )?;
    validate_optional_field_asset_ref(
        "/emissive_texture",
        m.emissive_texture.as_deref(),
        visits,
        references,
    )?;
    validate_optional_field_asset_ref(
        "/metallic_roughness_texture",
        m.metallic_roughness_texture.as_deref(),
        visits,
        references,
    )?;
    validate_optional_field_asset_ref(
        "/normal_texture",
        m.normal_texture.as_deref(),
        visits,
        references,
    )?;
    validate_optional_field_asset_ref(
        "/occlusion_texture",
        m.occlusion_texture.as_deref(),
        visits,
        references,
    )?;
    // `[optional_field("toon"), optional_field("palette")]`
    *visits += 1;
    if *visits > engine_model::MAX_ASSET_REFERENCE_VISITS {
        return Err(engine_model::Diagnostic::new(
            "asset_reference_limit",
            "",
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    let Some(toon) = &m.toon else {
        return Ok(());
    };
    *visits += 1;
    if *visits > engine_model::MAX_ASSET_REFERENCE_VISITS {
        return Err(engine_model::Diagnostic::new(
            "asset_reference_limit",
            "/toon",
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    let Some(palette) = toon.palette.as_deref() else {
        return Ok(());
    };
    *visits += 1;
    if *visits > engine_model::MAX_ASSET_REFERENCE_VISITS {
        return Err(engine_model::Diagnostic::new(
            "asset_reference_limit",
            "/toon/palette",
            "Asset resolution exceeds 65536 visited values per entity.",
        ));
    }
    if !engine_model::is_lowercase_sha256(palette) {
        return Err(engine_model::Diagnostic::new(
            "invalid_asset_id",
            "/toon/palette",
            "Declared asset reference must be a 64-character lowercase SHA256 content ID.",
        ));
    }
    *references += 1;
    if *references > engine_model::MAX_RESOLVED_ASSET_REFERENCES {
        return Err(engine_model::Diagnostic::new(
            "asset_reference_limit",
            "/toon/palette",
            "Asset resolution exceeds 4096 references per entity.",
        ));
    }
    Ok(())
}

pub(crate) fn mesh_runtime_eligible(_m: &Mesh) -> bool {
    true
}

pub(crate) fn validate_live_mesh(m: &Mesh, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    if m.node_index.is_none_or(|index| index < 2048) && engine_model::is_lowercase_sha256(&m.asset)
    {
        Some(Vec::new())
    } else {
        Some(vec![engine_model::Diagnostic::new(
            "invalid_component",
            path,
            "Mesh asset must be a 64-character lowercase SHA-256 content ID.",
        )])
    }
}

pub(crate) fn validate_live_mesh_assets(
    m: &Mesh,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    engine_model::validate_required_field_asset_ref("/asset", &m.asset, visits, references)
}

pub(crate) fn light_runtime_eligible(l: &Light) -> bool {
    let d = &l.0;
    d.color.iter().all(|&v| f32_wire_safe(v))
        && d.area_size.iter().all(|&v| f32_wire_safe(v))
        && f32_wire_safe(d.intensity)
        && f32_wire_safe(d.range)
        && f32_wire_safe(d.inner_cone)
        && f32_wire_safe(d.outer_cone)
        && f32_wire_safe(d.shadow_bias)
        && f32_wire_safe(d.shadow_normal_bias)
}

pub(crate) fn validate_live_light(l: &Light, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    if !light_runtime_eligible(l) {
        return None;
    }
    Some(
        l.0.validate()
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

pub(crate) fn pixel_snap_runtime_eligible(_p: &PixelSnap) -> bool {
    true
}

pub(crate) fn validate_live_pixel_snap(
    _p: &PixelSnap,
    _path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    Some(Vec::new())
}

pub(crate) fn dither_fade_runtime_eligible(d: &DitherFade) -> bool {
    f32_wire_safe(d.0.fade)
}

pub(crate) fn validate_live_dither_fade(
    d: &DitherFade,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !dither_fade_runtime_eligible(d) {
        return None;
    }
    Some(
        d.0.validate()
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

pub(crate) fn lod_runtime_eligible(l: &Lod) -> bool {
    f32_wire_safe(l.0.min_distance) && l.0.max_distance.is_none_or(f32_wire_safe)
}

pub(crate) fn validate_live_lod(l: &Lod, path: &str) -> Option<Vec<engine_model::Diagnostic>> {
    if !lod_runtime_eligible(l) {
        return None;
    }
    Some(
        l.0.validate()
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

pub(crate) fn light2d_runtime_eligible(l: &Light2d) -> bool {
    let d = &l.0;
    d.color.iter().all(|&v| f32_wire_safe(v))
        && f32_wire_safe(d.intensity)
        && f32_wire_safe(d.radius)
        && f32_wire_safe(d.soft_radius)
        && f32_wire_safe(d.height)
        && d.direction
            .is_none_or(|dir| f32_wire_safe(dir[0]) && f32_wire_safe(dir[1]))
        && f32_wire_safe(d.cone_angle_deg)
        && f32_wire_safe(d.inner_cone_angle_deg)
        && f32_wire_safe(d.falloff)
}

pub(crate) fn validate_live_light2d(
    l: &Light2d,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !light2d_runtime_eligible(l) {
        return None;
    }
    Some(
        l.0.validate()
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

pub(crate) fn light2d_env_runtime_eligible(e: &Light2dEnvironment) -> bool {
    e.0.ambient.iter().all(|&v| f32_wire_safe(v))
}

pub(crate) fn validate_live_light2d_env(
    e: &Light2dEnvironment,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !light2d_env_runtime_eligible(e) {
        return None;
    }
    Some(
        e.0.validate()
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

pub(crate) fn light2d_occluder_runtime_eligible(o: &Light2dOccluder) -> bool {
    o.0.vertices.iter().flatten().all(|&v| f32_wire_safe(v))
}

pub(crate) fn validate_live_light2d_occluder(
    o: &Light2dOccluder,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !light2d_occluder_runtime_eligible(o) {
        return None;
    }
    Some(
        o.0.validate()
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

pub(crate) fn light2d_receiver_runtime_eligible(r: &Light2dReceiver) -> bool {
    let d = &r.0;
    d.emissive_color.iter().all(|&v| f32_wire_safe(v))
        && f32_wire_safe(d.emissive_intensity)
        && f32_wire_safe(d.normal_strength)
        && f32_wire_safe(d.specular_intensity)
        && f32_wire_safe(d.shininess)
}

pub(crate) fn validate_live_light2d_receiver(
    r: &Light2dReceiver,
    path: &str,
) -> Option<Vec<engine_model::Diagnostic>> {
    if !light2d_receiver_runtime_eligible(r) {
        return None;
    }
    Some(
        r.0.validate()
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

pub(crate) fn validate_live_light2d_receiver_assets(
    r: &Light2dReceiver,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), engine_model::Diagnostic> {
    // Sorted order: `emissive_texture`, `normal_texture`.
    validate_optional_field_asset_ref(
        "/emissive_texture",
        r.0.emissive_texture.as_deref(),
        visits,
        references,
    )?;
    validate_optional_field_asset_ref(
        "/normal_texture",
        r.0.normal_texture.as_deref(),
        visits,
        references,
    )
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
