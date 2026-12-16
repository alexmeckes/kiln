//! Opt-in flat XY illumination. These declarations never grant physics authority.
use crate::{ComponentRegistry, Diagnostic, Scene, TRANSFORM, ValidationContext};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use serde_json::json;
use std::collections::{BTreeSet, HashMap};

pub const LIGHT2D: &str = "engine.light2d@1";
pub const LIGHT2D_ENVIRONMENT: &str = "engine.light2d_environment@1";
pub const LIGHT2D_RECEIVER: &str = "engine.light2d_receiver@1";
pub const LIGHT2D_OCCLUDER: &str = "engine.light2d_occluder@1";
pub const MAX_LIGHTS2D: usize = 32;
pub const MAX_OCCLUDERS2D: usize = 32;
pub const MAX_OCCLUDER_EDGES2D: usize = 128;

fn enabled() -> bool {
    true
}
fn white() -> [f32; 3] {
    [1.; 3]
}
fn one() -> f32 {
    1.
}
fn mask() -> u16 {
    1
}
fn radius() -> f32 {
    5.
}
fn min_layer() -> i16 {
    i16::MIN
}
fn max_layer() -> i16 {
    i16::MAX
}
fn ambient() -> [f32; 3] {
    [0.1; 3]
}
fn full_cone_deg() -> f32 {
    360.
}
fn default_falloff() -> f32 {
    1.
}
fn is_full_cone(value: &f32) -> bool {
    *value == 360.
}
fn is_default_falloff(value: &f32) -> bool {
    *value == 1.
}
fn is_black(color: &[f32; 3]) -> bool {
    *color == [0.; 3]
}
fn is_zero(value: &f32) -> bool {
    *value == 0.
}
fn default_shininess() -> f32 {
    32.
}
fn is_one(value: &f32) -> bool {
    *value == 1.
}
fn is_default_shininess(value: &f32) -> bool {
    *value == 32.
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Light2dDefinition {
    #[serde(default = "white")]
    pub color: [f32; 3],
    #[serde(default = "one")]
    pub intensity: f32,
    #[serde(default = "radius")]
    pub radius: f32,
    #[serde(default)]
    pub soft_radius: f32,
    #[serde(default = "one")]
    pub height: f32,
    #[serde(default = "mask")]
    pub receiver_mask: u16,
    #[serde(default = "mask")]
    pub shadow_mask: u16,
    #[serde(default = "min_layer")]
    pub min_layer: i16,
    #[serde(default = "max_layer")]
    pub max_layer: i16,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<[f32; 2]>,
    #[serde(default = "full_cone_deg", skip_serializing_if = "is_full_cone")]
    pub cone_angle_deg: f32,
    #[serde(default = "full_cone_deg", skip_serializing_if = "is_full_cone")]
    pub inner_cone_angle_deg: f32,
    #[serde(
        default = "default_falloff",
        skip_serializing_if = "is_default_falloff"
    )]
    pub falloff: f32,
}
impl Default for Light2dDefinition {
    fn default() -> Self {
        Self {
            color: white(),
            intensity: one(),
            radius: radius(),
            soft_radius: 0.,
            height: 1.,
            receiver_mask: mask(),
            shadow_mask: mask(),
            min_layer: min_layer(),
            max_layer: max_layer(),
            enabled: true,
            direction: None,
            cone_angle_deg: full_cone_deg(),
            inner_cone_angle_deg: full_cone_deg(),
            falloff: default_falloff(),
        }
    }
}
impl Light2dDefinition {
    pub fn validate(&self) -> Result<(), String> {
        validate_color(self.color, "Light color")?;
        if !self.intensity.is_finite()
            || !(0.0..=100.).contains(&self.intensity)
            || !self.radius.is_finite()
            || !(0.001..=10000.).contains(&self.radius)
        {
            return Err("2D light intensity must be within [0,100] and world-space radius within [0.001,10000]".into());
        }
        if !self.soft_radius.is_finite()
            || !(0. ..=self.radius).contains(&self.soft_radius)
            || !self.height.is_finite()
            || !(0.001..=10000.).contains(&self.height)
        {
            return Err("2D light soft_radius requires 0..radius and height 0.001..10000".into());
        }
        if self.min_layer > self.max_layer {
            return Err("2D light minimum layer exceeds maximum layer".into());
        }
        if let Some(dir) = self.direction {
            let len_sq = dir[0] * dir[0] + dir[1] * dir[1];
            if !dir[0].is_finite()
                || !dir[1].is_finite()
                || !(-1.0..=1.0).contains(&dir[0])
                || !(-1.0..=1.0).contains(&dir[1])
                || !len_sq.is_finite()
                || len_sq < 1e-6
            {
                return Err(
                    "2D light direction requires a finite nonzero XY vector with components in [-1,1]"
                        .into(),
                );
            }
        }
        if !self.cone_angle_deg.is_finite() || !(1.0..=360.0).contains(&self.cone_angle_deg) {
            return Err("2D light cone_angle_deg must be finite within [1,360]".into());
        }
        if !self.inner_cone_angle_deg.is_finite()
            || self.inner_cone_angle_deg < 0.0
            || self.inner_cone_angle_deg > self.cone_angle_deg
        {
            return Err(
                "2D light inner_cone_angle_deg must be finite within [0, cone_angle_deg]".into(),
            );
        }
        if !self.falloff.is_finite() || !(0.25..=8.0).contains(&self.falloff) {
            return Err("2D light falloff must be finite within [0.25,8]".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Light2dEnvironment {
    #[serde(default = "ambient")]
    pub ambient: [f32; 3],
}
impl Default for Light2dEnvironment {
    fn default() -> Self {
        Self { ambient: ambient() }
    }
}
impl Light2dEnvironment {
    pub fn validate(&self) -> Result<(), String> {
        validate_color(self.ambient, "2D ambient")
    }
}
fn validate_color(color: [f32; 3], label: &str) -> Result<(), String> {
    if color
        .iter()
        .any(|value| !value.is_finite() || !(0.0..=1.).contains(value))
    {
        Err(format!(
            "{label} requires three finite linear channels in [0,1]"
        ))
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Light2dReceiver {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_texture: Option<String>,
    #[serde(default = "mask")]
    pub mask: u16,
    #[serde(default, skip_serializing_if = "is_black")]
    pub emissive_color: [f32; 3],
    #[serde(default, skip_serializing_if = "is_zero")]
    pub emissive_intensity: f32,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub normal_strength: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub specular_intensity: f32,
    #[serde(
        default = "default_shininess",
        skip_serializing_if = "is_default_shininess"
    )]
    pub shininess: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive_texture: Option<String>,
}
impl Default for Light2dReceiver {
    fn default() -> Self {
        Self {
            mask: mask(),
            normal_texture: None,
            emissive_color: [0.; 3],
            emissive_intensity: 0.,
            normal_strength: 1.,
            specular_intensity: 0.,
            shininess: default_shininess(),
            emissive_texture: None,
        }
    }
}

impl Light2dReceiver {
    pub fn validate(&self) -> Result<(), String> {
        if self
            .normal_texture
            .as_ref()
            .is_some_and(|id| !crate::is_lowercase_sha256(id))
        {
            return Err("2D normal texture requires a lowercase SHA256 asset ID".into());
        }
        if self
            .emissive_texture
            .as_ref()
            .is_some_and(|id| !crate::is_lowercase_sha256(id))
        {
            return Err("2D emissive texture requires a lowercase SHA256 asset ID".into());
        }
        validate_color(self.emissive_color, "2D receiver emissive color")?;
        if !self.emissive_intensity.is_finite() || !(0.0..=20.0).contains(&self.emissive_intensity)
        {
            return Err("2D receiver emissive_intensity must be finite within [0,20]".into());
        }
        if !self.normal_strength.is_finite() || !(0.0..=4.0).contains(&self.normal_strength) {
            return Err("2D receiver normal_strength must be finite within [0,4]".into());
        }
        if !self.specular_intensity.is_finite() || !(0.0..=4.0).contains(&self.specular_intensity) {
            return Err("2D receiver specular_intensity must be finite within [0,4]".into());
        }
        if !self.shininess.is_finite() || !(1.0..=256.0).contains(&self.shininess) {
            return Err("2D receiver shininess must be finite within [1,256]".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Light2dOccluder {
    /// Simple closed polygon in the owner's local XY plane. Both windings work.
    pub vertices: Vec<[f32; 2]>,
    #[serde(default = "mask")]
    pub mask: u16,
    #[serde(default = "enabled")]
    pub enabled: bool,
}
impl Light2dOccluder {
    pub fn validate(&self) -> Result<(), String> {
        let n = self.vertices.len();
        if !(3..=16).contains(&n)
            || self
                .vertices
                .iter()
                .flatten()
                .any(|x| !x.is_finite() || x.abs() > 10000.)
        {
            return Err("2D occluder needs 3..16 simple polygon vertices within +/-10000".into());
        }
        for i in 0..n {
            let a = self.vertices[i];
            let b = self.vertices[(i + 1) % n];
            if (a[0] - b[0]).abs().max((a[1] - b[1]).abs()) < 0.00001 {
                return Err("2D occluder has a degenerate edge".into());
            }
        }
        validate_polygon_topology(&self.vertices, 0.000001)
    }
}

fn validate_polygon_topology(
    vertices: &[[f32; 2]],
    minimum_doubled_area: f64,
) -> Result<(), String> {
    let n = vertices.len();
    let origin = vertices[0];
    let mut area = 0f64;
    for i in 0..n {
        let a = vertices[i];
        let b = vertices[(i + 1) % n];
        // Subtract the first vertex before summing. World translations can be
        // near 1e6; the raw shoelace products would lose small polygon areas to
        // cancellation even when the uploaded f32 coordinates remain distinct.
        area += (a[0] as f64 - origin[0] as f64) * (b[1] as f64 - origin[1] as f64)
            - (a[1] as f64 - origin[1] as f64) * (b[0] as f64 - origin[0] as f64);
        for j in (i + 1)..n {
            if j == i + 1 || (i == 0 && j == n - 1) {
                continue;
            }
            if segments_intersect(a, b, vertices[j], vertices[(j + 1) % n]) {
                return Err("2D occluder polygon must be simple, without crossing or touching nonadjacent edges".into());
            }
        }
    }
    if area == 0. || area.abs() < minimum_doubled_area {
        return Err("2D occluder polygon must have nonzero area".into());
    }
    Ok(())
}

fn segments_intersect(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> bool {
    let orient = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
        (q[0] as f64 - p[0] as f64) * (r[1] as f64 - p[1] as f64)
            - (q[1] as f64 - p[1] as f64) * (r[0] as f64 - p[0] as f64)
    };
    let overlap =
        (0..2).all(|i| a[i].min(b[i]) <= c[i].max(d[i]) && c[i].min(d[i]) <= a[i].max(b[i]));
    overlap && orient(a, b, c) * orient(a, b, d) <= 0. && orient(c, d, a) * orient(c, d, b) <= 0.
}

/// Planar affine transforms allow XY shear/reflection, but never tilt into Z.
/// Bounds constrain uploaded coordinates; radius remains a world-space distance.
pub fn validate_lighting2d_matrix(matrix: [[f32; 4]; 4]) -> Result<(), String> {
    let m = Mat4::from_cols_array_2d(&matrix);
    let determinant = m.x_axis.x * m.y_axis.y - m.x_axis.y * m.y_axis.x;
    if matrix
        .iter()
        .flatten()
        .any(|v| !v.is_finite() || v.abs() > 1_000_000.)
        || m.x_axis.z.abs() > 0.00001
        || m.y_axis.z.abs() > 0.00001
        || m.z_axis.x.abs() > 0.00001
        || m.z_axis.y.abs() > 0.00001
        || m.x_axis.w != 0.
        || m.y_axis.w != 0.
        || m.z_axis.w != 0.
        || m.w_axis.w != 1.
        || determinant.abs() < 0.000001
        || m.z_axis.z.abs() < 0.000001
    {
        return Err("2D lighting needs a finite, nonsingular composed XY affine transform without Z tilt; matrix values must be within +/-1000000".into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct Transform {
    translation: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
}
fn decode_local_matrix(entity: &crate::EntityDef) -> Result<Mat4, String> {
    let Some(value) = entity.components.get(TRANSFORM) else {
        return Ok(Mat4::IDENTITY);
    };
    let t = Transform::deserialize(value).map_err(|e| e.to_string())?;
    let rotation = Quat::from_array(t.rotation);
    // Match the shared authored quaternion tolerance; casting its f64
    // JSON channels to f32 may add a few ULPs before composition.
    if !rotation.is_finite() || (rotation.length_squared() - 1.).abs() > 0.001 + 4. * f32::EPSILON {
        return Err("Invalid lighting ancestor rotation".into());
    }
    Ok(Mat4::from_scale_rotation_translation(
        Vec3::from(t.scale),
        rotation,
        Vec3::from(t.translation),
    ))
}

fn world_matrix<'scene>(
    scene: &'scene Scene,
    id: &'scene str,
    cache: &mut HashMap<&'scene str, Mat4>,
) -> Result<Mat4, String> {
    if let Some(&cached) = cache.get(id) {
        return Ok(cached);
    }
    let start_entity = scene.entities.get(id).ok_or("Missing lighting ancestor")?;
    // Root fast path: avoid Vec/BTreeSet allocations for entities with no parent.
    if start_entity.parent.is_none() {
        return decode_local_matrix(start_entity);
    }
    // Iterative composition also handles the maximum-depth authored hierarchy
    // without using one native/Wasm call-stack frame per ancestor.
    let mut chain = Vec::new();
    let mut visiting = BTreeSet::new();
    let mut cursor = Some(id);
    let mut matrix = Mat4::IDENTITY;
    while let Some(current) = cursor {
        if let Some(&cached) = cache.get(current) {
            matrix = cached;
            break;
        }
        if !visiting.insert(current) {
            return Err("Cyclic lighting hierarchy".into());
        }
        let entity = scene
            .entities
            .get(current)
            .ok_or("Missing lighting ancestor")?;
        let local = decode_local_matrix(entity)?;
        chain.push((current, local));
        cursor = entity.parent.as_deref();
    }
    for (current, local) in chain.into_iter().rev() {
        matrix *= local;
        cache.insert(current, matrix);
    }
    Ok(matrix)
}

/// Validated world-space polygon used by both source and raw renderer admission.
pub fn lighting2d_occluder_vertices(
    occluder: &Light2dOccluder,
    matrix: [[f32; 4]; 4],
) -> Result<Vec<[f32; 2]>, String> {
    occluder.validate()?;
    validate_lighting2d_matrix(matrix)?;
    lighting2d_occluder_vertices_prevalidated(occluder, Mat4::from_cols_array_2d(&matrix))
}

fn lighting2d_occluder_vertices_prevalidated(
    occluder: &Light2dOccluder,
    matrix: Mat4,
) -> Result<Vec<[f32; 2]>, String> {
    let mut vertices = Vec::with_capacity(occluder.vertices.len());
    for p in &occluder.vertices {
        let world = matrix.transform_point3(Vec3::new(p[0], p[1], 0.));
        if !world.is_finite() || world.abs().max_element() > 1_000_000. {
            return Err("2D occluder world vertices exceed +/-1000000".into());
        }
        vertices.push([world.x, world.y]);
    }
    let n = vertices.len();
    for i in 0..n {
        let a = vertices[i];
        let b = vertices[(i + 1) % n];
        let dx = a[0] - b[0];
        let dy = a[1] - b[1];
        if dx * dx + dy * dy < 0.0000000001 {
            return Err("2D occluder composed transform collapses an edge".into());
        }
    }
    // A nonsingular affine matrix preserves topology in exact arithmetic, but
    // f32 upload coordinates can become collinear or intersect after rounding.
    // Recheck the actual world polygon without applying the local area floor
    // a second time: a valid small world-space polygon may be uniformly scaled.
    validate_polygon_topology(&vertices, 0.)?;
    Ok(vertices)
}

pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry
        .register::<Light2dDefinition>(
            LIGHT2D,
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"description":"Flat XY point or cone spotlight. Radius is world-space; masks select opted-in sprite/tile receivers and polygon shadows. Layer bounds are inclusive. Zero shadow_mask disables shadows. Absent direction emits omnidirectional 360-degree light.","fields":{"color":{"type":"number_array","length":3,"minimum":0,"maximum":1,"default":[1,1,1]},"intensity":{"type":"number","minimum":0,"maximum":100,"default":1},"radius":{"type":"number","minimum":0.001,"maximum":10000,"default":5},"soft_radius":{"type":"number","minimum":0,"maximum":10000,"default":0},"height":{"type":"number","minimum":0.001,"maximum":10000,"default":1},"receiver_mask":{"type":"integer","minimum":0,"maximum":65535,"default":1},"shadow_mask":{"type":"integer","minimum":0,"maximum":65535,"default":1},"min_layer":{"type":"integer","minimum":-32768,"maximum":32767,"default":-32768},"max_layer":{"type":"integer","minimum":-32768,"maximum":32767,"default":32767},"enabled":{"type":"boolean","default":true},"direction":{"type":"number_array","length":2,"minimum":-1,"maximum":1,"optional":true},"cone_angle_deg":{"type":"number","minimum":1,"maximum":360,"default":360},"inner_cone_angle_deg":{"type":"number","minimum":0,"maximum":360,"default":360},"falloff":{"type":"number","minimum":0.25,"maximum":8,"default":1}}}"#,
            ),
            Light2dDefinition::validate,
        )
        .expect("unique 2D light");
    registry
        .register::<Light2dEnvironment>(
            LIGHT2D_ENVIRONMENT,
            crate::parse_static_json(
                r#"{"description":"One active 2D ambient environment. Absent environment uses linear [0.1,0.1,0.1]; unlit geometry ignores it.","fields":{"ambient":{"type":"number_array","length":3,"minimum":0,"maximum":1,"default":[0.1,0.1,0.1]}}}"#,
            ),
            Light2dEnvironment::validate,
        )
        .expect("unique 2D environment");
    registry
        .register::<Light2dReceiver>(
            LIGHT2D_RECEIVER,
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"description":"Opt a sprite or tilemap into flat 2D lighting with optional tangent-space normal strength, Blinn-Phong specular glint, and selective emissive masking. Mask zero receives ambient only. Receiver emissive and material program emission remain unlit.","fields":{"normal_texture":{"type":"asset","kind":"texture","optional":true},"mask":{"type":"integer","minimum":0,"maximum":65535,"default":1},"emissive_color":{"type":"number_array","length":3,"minimum":0,"maximum":1,"default":[0,0,0]},"emissive_intensity":{"type":"number","minimum":0,"maximum":20,"default":0},"normal_strength":{"type":"number","minimum":0,"maximum":4,"default":1},"specular_intensity":{"type":"number","minimum":0,"maximum":4,"default":0},"shininess":{"type":"number","minimum":1,"maximum":256,"default":32},"emissive_texture":{"type":"asset","kind":"texture","optional":true}}}"#,
            ),
            Light2dReceiver::validate,
        )
        .expect("unique 2D receiver");
    registry
        .register::<Light2dOccluder>(
            LIGHT2D_OCCLUDER,
            crate::parse_static_json(
                r#"{"requires":["engine.transform3d@1"],"description":"Simple closed local XY polygon casting hard 2D shadows; 3..16 vertices, either winding. Independent of physics, painter order and Z.","fields":{"vertices":{"type":"array","min_length":3,"max_length":16,"items":{"type":"number_array","length":2,"minimum":-10000,"maximum":10000}},"mask":{"type":"integer","minimum":0,"maximum":65535,"default":1},"enabled":{"type":"boolean","default":true}}}"#,
            ),
            Light2dOccluder::validate,
        )
        .expect("unique 2D occluder");
    registry
        .register_context_scene_validator("engine.lighting2d@1", validate_lighting2d_context)
        .expect("unique 2D lighting validator");
}

fn validate_lighting2d_context(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    if !context.has_component(LIGHT2D)
        && !context.has_component(LIGHT2D_OCCLUDER)
        && !context.has_component(LIGHT2D_RECEIVER)
        && !context.has_component(LIGHT2D_ENVIRONMENT)
    {
        return Vec::new();
    }
    validate_lighting2d_inner(context.scene(), Some(context))
}

pub fn validate_lighting2d_scene(scene: &Scene) -> Vec<Diagnostic> {
    validate_lighting2d_inner(scene, None)
}

fn validate_lighting2d_inner(
    scene: &Scene,
    context: Option<&ValidationContext<'_>>,
) -> Vec<Diagnostic> {
    let mut diagnostics = vec![];
    let (mut lights, mut occluders, mut edges, mut environments) = (0, 0, 0, 0);
    let mut cache = HashMap::new();
    for (id, entity) in &scene.entities {
        let c = &entity.components;
        let has_receiver = c.contains_key(LIGHT2D_RECEIVER);
        let has_light = c.contains_key(LIGHT2D);
        let has_occluder = c.contains_key(LIGHT2D_OCCLUDER);
        let has_env = c.contains_key(LIGHT2D_ENVIRONMENT);
        if !has_receiver && !has_light && !has_occluder && !has_env {
            continue;
        }
        if has_receiver && !c.contains_key("engine.sprite@1") && !c.contains_key("engine.tilemap@1")
        {
            diagnostics.push(Diagnostic::new(
                "lighting2d_receiver_geometry",
                format!("/entities/{id}/components"),
                "A 2D lighting receiver requires a sprite or tilemap on the same entity",
            ));
        }
        let decoded_occluder = if has_occluder {
            if let Some(ctx) = context {
                ctx.decode::<Light2dOccluder>(id, LIGHT2D_OCCLUDER)
                    .ok()
                    .flatten()
            } else {
                c.get(LIGHT2D_OCCLUDER)
                    .and_then(|v| Light2dOccluder::deserialize(v).ok())
                    .map(std::rc::Rc::new)
            }
        } else {
            None
        };
        if has_light || has_occluder || has_receiver {
            let result = world_matrix(scene, id, &mut cache).and_then(|m| {
                validate_lighting2d_matrix(m.to_cols_array_2d())?;
                if let Some(occluder) = decoded_occluder.as_deref() {
                    occluder.validate()?;
                    lighting2d_occluder_vertices_prevalidated(occluder, m)?;
                }
                Ok(())
            });
            if let Err(message) = result {
                diagnostics.push(Diagnostic::new(
                    "lighting2d_transform",
                    format!("/entities/{id}/components"),
                    message,
                ));
            }
        }
        if c.get("engine.presentation@1")
            .and_then(|p| p["active"].as_bool())
            == Some(false)
        {
            continue;
        }
        environments += usize::from(has_env);
        if has_light {
            let decoded_light = if let Some(ctx) = context {
                ctx.decode::<Light2dDefinition>(id, LIGHT2D).ok().flatten()
            } else {
                c.get(LIGHT2D)
                    .and_then(|v| Light2dDefinition::deserialize(v).ok())
                    .map(std::rc::Rc::new)
            };
            if let Some(light) = decoded_light {
                lights += usize::from(light.enabled);
            }
        }
        if let Some(occluder) = decoded_occluder.as_deref()
            && occluder.enabled
        {
            occluders += 1;
            edges += occluder.vertices.len();
        }
    }
    if lights > MAX_LIGHTS2D
        || occluders > MAX_OCCLUDERS2D
        || edges > MAX_OCCLUDER_EDGES2D
        || environments > 1
    {
        diagnostics.push(Diagnostic::new("lighting2d_budget","/entities",format!("2D lighting allows {MAX_LIGHTS2D} active lights, {MAX_OCCLUDERS2D} active occluders, {MAX_OCCLUDER_EDGES2D} total active polygon edges and one active environment")));
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    #[test]
    fn soft_shape_bounds_and_normal_dependency() {
        let mut light = super::Light2dDefinition::default();
        light.soft_radius = light.radius + 1.;
        assert!(light.validate().is_err());
        light.soft_radius = 0.5;
        light.height = 0.;
        assert!(light.validate().is_err());
        light.height = 1.;
        assert!(light.validate().is_ok());
        let id = "b".repeat(64);
        let receiver = super::Light2dReceiver {
            normal_texture: Some(id.clone()),
            ..Default::default()
        };
        assert!(receiver.validate().is_ok());
        let refs = crate::default_registry()
            .component_asset_references(
                super::LIGHT2D_RECEIVER,
                &serde_json::to_value(receiver).unwrap(),
            )
            .unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].asset_id, id);
        assert_eq!(refs[0].kind, crate::AssetKind::Texture);
        assert!(
            super::Light2dReceiver {
                normal_texture: Some("invalid".into()),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }

    use super::*;
    fn scene() -> Scene {
        serde_json::from_value(json!({"schema_version":1,"id":"64000000-0000-4000-8000-000000000001","label":"Lighting","entities":{
            "64000000-0000-4000-8000-000000000002":{"label":"Parent","parent":null,"components":{"engine.transform3d@1":{"translation":[2,3,0],"rotation":[0,0,0.70710677,0.70710677],"scale":[2,2,1]}}},
            "64000000-0000-4000-8000-000000000003":{"label":"Lamp","parent":"64000000-0000-4000-8000-000000000002","components":{"engine.transform3d@1":{"translation":[1,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.light2d@1":{}}}
        }})).unwrap()
    }
    #[test]
    fn authored_lighting_composes_planar_parents_and_rejects_tilt() {
        let mut source = scene();
        assert!(source.validate().is_empty(), "{:?}", source.validate());
        let matrix = world_matrix(
            &source,
            "64000000-0000-4000-8000-000000000003",
            &mut HashMap::new(),
        )
        .unwrap();
        assert!(
            matrix
                .transform_point3(Vec3::ZERO)
                .distance(Vec3::new(2., 5., 0.))
                < 0.00001
        );
        source
            .entities
            .get_mut("64000000-0000-4000-8000-000000000002")
            .unwrap()
            .components
            .get_mut(TRANSFORM)
            .unwrap()["rotation"] = json!([0.70710677, 0, 0, 0.70710677]);
        assert!(
            source
                .validate()
                .iter()
                .any(|d| d.code == "lighting2d_transform")
        );
    }
    #[test]
    fn polygons_support_concavity_but_reject_crossings_and_world_overflow() {
        let mut polygon = Light2dOccluder {
            vertices: vec![[0., 0.], [2., 0.], [1., 1.], [2., 2.], [0., 2.]],
            mask: 1,
            enabled: true,
        };
        assert!(polygon.validate().is_ok());
        polygon.vertices.reverse();
        assert!(polygon.validate().is_ok());
        polygon.vertices = vec![[0., 0.], [2., 2.], [0., 2.], [2., 0.]];
        assert!(polygon.validate().is_err());
        polygon.vertices = vec![[0., 0.], [10000., 0.], [0., 10000.]];
        assert!(
            lighting2d_occluder_vertices(
                &polygon,
                Mat4::from_scale(Vec3::splat(1000.)).to_cols_array_2d()
            )
            .is_err()
        );
    }
    #[test]
    fn composed_coordinates_must_preserve_polygon_topology_after_f32_rounding() {
        let polygon = Light2dOccluder {
            vertices: vec![[0., 0.], [1., 0.], [0., 1.]],
            mask: 1,
            enabled: true,
        };
        let matrix = [
            [1., 0., 0., 0.],
            [2., 0.01, 0., 0.],
            [0., 0., 1., 0.],
            [999990., 999990., 0., 1.],
        ];
        assert!(polygon.validate().is_ok());
        assert!(validate_lighting2d_matrix(matrix).is_ok());
        let transform = Mat4::from_cols_array_2d(&matrix);
        let points: Vec<_> = polygon
            .vertices
            .iter()
            .map(|p| transform.transform_point3(Vec3::new(p[0], p[1], 0.)))
            .collect();
        assert_eq!(points[0].y, points[1].y);
        assert_eq!(points[1].y, points[2].y);
        assert!(points[0].x < points[1].x && points[1].x < points[2].x);
        assert!(points.iter().all(|p| p.abs().max_element() <= 1_000_000.));
        let error = lighting2d_occluder_vertices(&polygon, matrix).unwrap_err();
        assert!(error.contains("nonzero area"), "{error}");
        // Translation alone, including large valid world coordinates, remains legal.
        let valid = Mat4::from_translation(Vec3::new(999990., 999990., 0.));
        assert!(lighting2d_occluder_vertices(&polygon, valid.to_cols_array_2d()).is_ok());
    }

    #[test]
    fn masks_layers_receiver_geometry_and_active_budgets_are_explicit() {
        assert!(serde_json::from_value::<Light2dReceiver>(json!({"mask":65536})).is_err());
        assert!(
            Light2dDefinition {
                min_layer: 2,
                max_layer: 1,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        let mut source = scene();
        let lamp = source.entities["64000000-0000-4000-8000-000000000003"].clone();
        // 1 existing + 31 more = MAX_LIGHTS2D (32) active lights is legal.
        for n in 10..41 {
            source
                .entities
                .insert(format!("64000000-0000-4000-8000-{n:012}"), lamp.clone());
        }
        assert!(
            !source
                .validate()
                .iter()
                .any(|d| d.code == "lighting2d_budget")
        );
        // 33rd active light exceeds MAX_LIGHTS2D (32).
        source
            .entities
            .insert("64000000-0000-4000-8000-000000000041".into(), lamp);
        assert!(
            source
                .validate()
                .iter()
                .any(|d| d.code == "lighting2d_budget")
        );
        for entity in source.entities.values_mut() {
            if let Some(light) = entity.components.get_mut(LIGHT2D) {
                light["enabled"] = json!(false);
            }
        }
        assert!(
            !source
                .validate()
                .iter()
                .any(|d| d.code == "lighting2d_budget")
        );
        source
            .entities
            .get_mut("64000000-0000-4000-8000-000000000003")
            .unwrap()
            .components
            .insert(LIGHT2D_RECEIVER.into(), json!({}));
        assert!(
            source
                .validate()
                .iter()
                .any(|d| d.code == "lighting2d_receiver_geometry")
        );
    }
    #[test]
    fn long_hierarchy_composition_is_iterative() {
        let mut source = scene();
        for n in 10..2000 {
            let mut entity = source.entities["64000000-0000-4000-8000-000000000002"].clone();
            entity.parent = if n == 10 {
                None
            } else {
                Some(format!("64000000-0000-4000-8000-{:012}", n - 1))
            };
            entity.components.insert(
                TRANSFORM.into(),
                json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
            );
            source
                .entities
                .insert(format!("64000000-0000-4000-8000-{n:012}"), entity);
        }
        assert!(
            world_matrix(
                &source,
                "64000000-0000-4000-8000-000000001999",
                &mut HashMap::new()
            )
            .is_ok()
        );
    }

    #[test]
    fn spot_cone_falloff_and_emissive_validation_and_defaults() {
        // Legacy empty JSON deserializes with exact point-light & zero-emissive defaults.
        let legacy_light: Light2dDefinition = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy_light, Light2dDefinition::default());
        assert_eq!(legacy_light.direction, None);
        assert_eq!(legacy_light.cone_angle_deg, 360.0);
        assert_eq!(legacy_light.inner_cone_angle_deg, 360.0);
        assert_eq!(legacy_light.falloff, 1.0);
        assert!(legacy_light.validate().is_ok());
        let serialized_light = serde_json::to_value(&legacy_light).unwrap();
        assert!(serialized_light.get("direction").is_none());
        assert!(serialized_light.get("cone_angle_deg").is_none());
        assert!(serialized_light.get("inner_cone_angle_deg").is_none());
        assert!(serialized_light.get("falloff").is_none());

        let legacy_receiver: Light2dReceiver = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy_receiver, Light2dReceiver::default());
        assert_eq!(legacy_receiver.emissive_color, [0.0; 3]);
        assert_eq!(legacy_receiver.emissive_intensity, 0.0);
        assert!(legacy_receiver.validate().is_ok());
        let serialized_receiver = serde_json::to_value(&legacy_receiver).unwrap();
        assert!(serialized_receiver.get("emissive_color").is_none());
        assert!(serialized_receiver.get("emissive_intensity").is_none());

        // Valid spot cone with penumbra and custom falloff.
        let spot = Light2dDefinition {
            direction: Some([1.0, 0.0]),
            cone_angle_deg: 75.0,
            inner_cone_angle_deg: 35.0,
            falloff: 2.5,
            ..Default::default()
        };
        assert!(spot.validate().is_ok());
        let roundtrip: Light2dDefinition =
            serde_json::from_value(serde_json::to_value(&spot).unwrap()).unwrap();
        assert_eq!(roundtrip, spot);

        // Invalid direction, cone angles, and falloff are rejected.
        for bad in [
            Light2dDefinition {
                direction: Some([0.0, 0.0]),
                ..Default::default()
            },
            Light2dDefinition {
                direction: Some([f32::NAN, 0.0]),
                ..Default::default()
            },
            Light2dDefinition {
                direction: Some([1.5, 0.0]),
                ..Default::default()
            },
            Light2dDefinition {
                cone_angle_deg: 0.5,
                inner_cone_angle_deg: 0.25,
                ..Default::default()
            },
            Light2dDefinition {
                cone_angle_deg: 361.0,
                inner_cone_angle_deg: 360.0,
                ..Default::default()
            },
            Light2dDefinition {
                cone_angle_deg: 60.0,
                inner_cone_angle_deg: 70.0,
                ..Default::default()
            },
            Light2dDefinition {
                cone_angle_deg: 60.0,
                inner_cone_angle_deg: -1.0,
                ..Default::default()
            },
            Light2dDefinition {
                falloff: 0.1,
                ..Default::default()
            },
            Light2dDefinition {
                falloff: 8.5,
                ..Default::default()
            },
            Light2dDefinition {
                falloff: f32::INFINITY,
                ..Default::default()
            },
        ] {
            assert!(bad.validate().is_err(), "expected invalid light: {bad:?}");
        }

        // Valid and invalid receiver emissive fields.
        let glow = Light2dReceiver {
            emissive_color: [0.2, 0.8, 1.0],
            emissive_intensity: 4.5,
            ..Default::default()
        };
        assert!(glow.validate().is_ok());
        let glow_rt: Light2dReceiver =
            serde_json::from_value(serde_json::to_value(&glow).unwrap()).unwrap();
        assert_eq!(glow_rt, glow);

        for bad in [
            Light2dReceiver {
                emissive_color: [-0.1, 0.0, 0.0],
                emissive_intensity: 1.0,
                ..Default::default()
            },
            Light2dReceiver {
                emissive_color: [1.1, 0.0, 0.0],
                emissive_intensity: 1.0,
                ..Default::default()
            },
            Light2dReceiver {
                emissive_color: [1.0, 1.0, 1.0],
                emissive_intensity: -0.1,
                ..Default::default()
            },
            Light2dReceiver {
                emissive_color: [1.0, 1.0, 1.0],
                emissive_intensity: 20.5,
                ..Default::default()
            },
            Light2dReceiver {
                emissive_color: [1.0, 1.0, 1.0],
                emissive_intensity: f32::NAN,
                ..Default::default()
            },
        ] {
            assert!(
                bad.validate().is_err(),
                "expected invalid receiver: {bad:?}"
            );
        }
    }

    #[test]
    fn receiver_normal_strength_specular_shininess_and_emissive_texture_contract() {
        // Legacy `{}` preserves exact defaults and omits new optional fields on serialize.
        let legacy: Light2dReceiver = serde_json::from_value(json!({})).unwrap();
        assert_eq!(legacy.normal_strength, 1.0);
        assert_eq!(legacy.specular_intensity, 0.0);
        assert_eq!(legacy.shininess, 32.0);
        assert_eq!(legacy.emissive_texture, None);
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("normal_strength").is_none());
        assert!(serialized.get("specular_intensity").is_none());
        assert!(serialized.get("shininess").is_none());
        assert!(serialized.get("emissive_texture").is_none());

        // Non-default values round-trip and expose both normal_texture and emissive_texture refs.
        let normal_id = "a".repeat(64);
        let emissive_id = "c".repeat(64);
        let full = Light2dReceiver {
            normal_texture: Some(normal_id.clone()),
            mask: 3,
            emissive_color: [0.4, 0.9, 1.0],
            emissive_intensity: 3.5,
            normal_strength: 2.25,
            specular_intensity: 1.5,
            shininess: 64.0,
            emissive_texture: Some(emissive_id.clone()),
        };
        assert!(full.validate().is_ok());
        let roundtrip: Light2dReceiver =
            serde_json::from_value(serde_json::to_value(&full).unwrap()).unwrap();
        assert_eq!(roundtrip, full);

        let refs = crate::default_registry()
            .component_asset_references(LIGHT2D_RECEIVER, &serde_json::to_value(&full).unwrap())
            .unwrap();
        let ref_ids: Vec<&str> = refs.iter().map(|r| r.asset_id.as_str()).collect();
        assert_eq!(ref_ids, vec![emissive_id.as_str(), normal_id.as_str()]);
        assert!(refs.iter().all(|r| r.kind == crate::AssetKind::Texture));

        // Out-of-bounds or malformed values fail validation cleanly.
        for bad in [
            Light2dReceiver {
                normal_strength: -0.01,
                ..Default::default()
            },
            Light2dReceiver {
                normal_strength: 4.5,
                ..Default::default()
            },
            Light2dReceiver {
                normal_strength: f32::NAN,
                ..Default::default()
            },
            Light2dReceiver {
                specular_intensity: -0.1,
                ..Default::default()
            },
            Light2dReceiver {
                specular_intensity: 4.1,
                ..Default::default()
            },
            Light2dReceiver {
                shininess: 0.5,
                ..Default::default()
            },
            Light2dReceiver {
                shininess: 257.0,
                ..Default::default()
            },
            Light2dReceiver {
                shininess: f32::INFINITY,
                ..Default::default()
            },
            Light2dReceiver {
                emissive_texture: Some("not-a-sha256".into()),
                ..Default::default()
            },
        ] {
            assert!(
                bad.validate().is_err(),
                "expected invalid receiver: {bad:?}"
            );
        }
    }
}
