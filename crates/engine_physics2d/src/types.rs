use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};

pub const RIGID_BODY2D: &str = "engine.rigid_body2d@1";
pub const COLLIDER2D: &str = "engine.collider2d@1";
pub const PHYSICS2D_STATE: &str = "engine.physics2d.state@1";
pub const PHYSICS2D_SETTINGS: &str = "engine.physics2d.settings@1";
pub const MAX_BODIES2D: usize = 2048;
pub const MAX_POLYGON_VERTICES2D: usize = 32;
pub const MAX_COLLIDER_PARTS2D: usize = 16;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BodyKind2d {
    #[default]
    Dynamic,
    Fixed,
    Kinematic,
}

/// Velocity is world XY meters/second; angular velocity is radians/second.
/// Both are controls before physics2d.step and measured solver outputs afterward.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct RigidBody2d {
    pub kind: BodyKind2d,
    pub mass: f32,
    pub velocity: [f32; 2],
    pub angular_velocity: f32,
    pub gravity_scale: f32,
    pub lock_rotation: bool,
}
impl Default for RigidBody2d {
    fn default() -> Self {
        Self {
            kind: BodyKind2d::Dynamic,
            mass: 1.,
            velocity: [0.; 2],
            angular_velocity: 0.,
            gravity_scale: 1.,
            lock_rotation: false,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ColliderShape2d {
    #[default]
    Box,
    Circle,
    Capsule,
    Polygon,
    Compound,
}
/// Explicit local geometry for a compound child or a read-only shape query.
/// Sizes are full width/height, including capsule caps. Polygon order is retained.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConvexShape2d {
    Box { size: [f32; 2] },
    Circle { diameter: f32 },
    Capsule { size: [f32; 2] },
    Polygon { vertices: Vec<[f32; 2]> },
}
impl Default for ConvexShape2d {
    fn default() -> Self {
        Self::Box { size: [1.; 2] }
    }
}
/// One convex child in authored order. Rotation is local Z radians. All children
/// share the entity's material, sensor state and collision masks.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ColliderPart2d {
    pub shape: ConvexShape2d,
    #[serde(default)]
    pub translation: [f32; 2],
    #[serde(default)]
    pub rotation: f32,
}
/// One collider per body. Primitive XY scale is full width/height; polygon
/// vertices and compound child geometry are local units multiplied by scale.
/// A pair collides when BOTH membership/filter intersections are nonempty.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Collider2d {
    pub shape: ColliderShape2d,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub vertices: Vec<[f32; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<ColliderPart2d>,
    pub sensor: bool,
    pub friction: f32,
    pub restitution: f32,
    pub memberships: u32,
    pub filter: u32,
}
impl Default for Collider2d {
    fn default() -> Self {
        Self {
            shape: ColliderShape2d::Box,
            vertices: vec![],
            parts: vec![],
            sensor: false,
            friction: 0.6,
            restitution: 0.,
            memberships: u32::MAX,
            filter: u32::MAX,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Physics2dSettings {
    pub gravity: [f32; 2],
}
impl Default for Physics2dSettings {
    fn default() -> Self {
        Self {
            gravity: [0., -9.81],
        }
    }
}
pub(crate) fn bounded(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}
pub(crate) fn validate_body(body: &RigidBody2d) -> Result<(), String> {
    if !bounded(body.mass, 0.001, 100000.)
        || !body.velocity.iter().all(|v| bounded(*v, -1000., 1000.))
        || !bounded(body.angular_velocity, -1000., 1000.)
        || !bounded(body.gravity_scale, -10., 10.)
        || (body.lock_rotation && body.angular_velocity != 0.)
        || (body.kind == BodyKind2d::Fixed
            && (body.velocity != [0.; 2] || body.angular_velocity != 0.))
    {
        return Err("2D body requires bounded positive mass, finite velocities/gravity, zero angular velocity when rotation is locked, and zero velocity for fixed bodies".into());
    }
    Ok(())
}
pub(crate) fn validate_collider(collider: &Collider2d) -> Result<(), String> {
    if !bounded(collider.friction, 0., 10.) || !bounded(collider.restitution, 0., 1.) {
        return Err("2D collider requires friction 0..10 and restitution 0..1".into());
    }
    crate::geometry::validate_collider_geometry(collider)
}
pub(crate) fn validate_settings(settings: &Physics2dSettings) -> Result<(), String> {
    if !settings.gravity.iter().all(|v| bounded(*v, -100., 100.)) {
        return Err("2D gravity must be finite within +/-100".into());
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    const _: () = assert!(MAX_POLYGON_VERTICES2D == 32);
    const _: () = assert!(MAX_COLLIDER_PARTS2D == 16);
    builder.register_component::<RigidBody2d>(
        RIGID_BODY2D,
        engine_model::parse_static_json(
            r#"{
        "requires":["engine.transform3d@1","engine.collider2d@1"],
        "description":"Dedicated XY physics. Write velocities/pose before physics2d.step; read solved velocities afterward. Z is presentation depth. No nested physical authority or transform animation.",
        "fields":{
            "kind":{"type":"string","enum":["dynamic","fixed","kinematic"],"default":"dynamic"},
            "mass":{"type":"number","minimum":0.001,"maximum":100000,"default":1},
            "velocity":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000,"default":[0,0]},
            "angular_velocity":{"type":"number","minimum":-1000,"maximum":1000,"default":0},
            "gravity_scale":{"type":"number","minimum":-10,"maximum":10,"default":1},
            "lock_rotation":{"type":"boolean","default":false}
        }
    }"#,
        ),
        validate_body,
    )?;
    let mut collider = engine_model::parse_static_json(
        r#"{
        "requires":["engine.transform3d@1","engine.rigid_body2d@1"],
        "description":"One primitive, strictly convex CCW polygon, or authored-order compound. Primitive transform XY scale is full size; polygon points and compound parts are local units multiplied by scale. Compound requires equal XY scale. No automatic hull, winding repair or concave decomposition. All parts share material/sensor/masks.",
        "fields":{
            "shape":{"type":"string","enum":["box","circle","capsule","polygon","compound"],"default":"box"},
            "vertices":{"type":"array","max_items":32,"items":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000},"description":"Polygon only: 3..32 counter-clockwise strictly convex points, edges at least 0.001 local and world units; empty otherwise."},
            "parts":{"type":"array","max_items":16,"items":{"type":"object","fields":{"shape":null,"translation":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000,"default":[0,0]},"rotation":{"type":"number","minimum":0,"maximum":0,"default":0}}},"description":"Compound only: 1..16 convex children in stable authored order. No nested compounds. Local and world extents bounded within +/-1000."},
            "sensor":{"type":"boolean","default":false},
            "friction":{"type":"number","minimum":0,"maximum":10,"default":0.6},
            "restitution":{"type":"number","minimum":0,"maximum":1,"default":0},
            "memberships":{"type":"integer","minimum":0,"maximum":4294967295,"default":4294967295},
            "filter":{"type":"integer","minimum":0,"maximum":4294967295,"default":4294967295}
        }
    }"#,
    );
    let part_fields = &mut collider["fields"]["parts"]["items"]["fields"];
    part_fields["shape"] = crate::geometry::convex_shape_schema();
    part_fields["rotation"]["minimum"] = (-std::f32::consts::TAU).into();
    part_fields["rotation"]["maximum"] = std::f32::consts::TAU.into();
    builder.register_component::<Collider2d>(COLLIDER2D, collider, validate_collider)?;
    Ok(())
}
