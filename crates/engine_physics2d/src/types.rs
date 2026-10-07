use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const RIGID_BODY2D: &str = "engine.rigid_body2d@1";
pub const COLLIDER2D: &str = "engine.collider2d@1";
pub const PHYSICS2D_STATE: &str = "engine.physics2d.state@1";
pub const PHYSICS2D_SETTINGS: &str = "engine.physics2d.settings@1";
pub const MAX_BODIES2D: usize = 2048;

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
}
/// One centered collider per body. XY transform scale is full width/height.
/// A pair collides when BOTH membership/filter intersections are nonempty.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Collider2d {
    pub shape: ColliderShape2d,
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
    Ok(())
}
pub(crate) fn validate_settings(settings: &Physics2dSettings) -> Result<(), String> {
    if !settings.gravity.iter().all(|v| bounded(*v, -100., 100.)) {
        return Err("2D gravity must be finite within +/-100".into());
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<RigidBody2d>(RIGID_BODY2D, json!({
        "requires":["engine.transform3d@1",COLLIDER2D],
        "description":"Dedicated XY physics. Write velocities/pose before physics2d.step; read solved velocities afterward. Z is presentation depth. No nested physical authority or transform animation.",
        "fields":{
            "kind":{"type":"string","enum":["dynamic","fixed","kinematic"],"default":"dynamic"},
            "mass":{"type":"number","minimum":0.001,"maximum":100000,"default":1},
            "velocity":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000,"default":[0,0]},
            "angular_velocity":{"type":"number","minimum":-1000,"maximum":1000,"default":0},
            "gravity_scale":{"type":"number","minimum":-10,"maximum":10,"default":1},
            "lock_rotation":{"type":"boolean","default":false}
        }
    }), validate_body)?;
    builder.register_component::<Collider2d>(COLLIDER2D, json!({
        "requires":["engine.transform3d@1",RIGID_BODY2D],
        "description":"Centered box/circle/vertical capsule. Transform XY scale is full size in meters; capsule height includes both caps. Circle needs equal XY scale. Membership/filter masks use mutual AND filtering.",
        "fields":{
            "shape":{"type":"string","enum":["box","circle","capsule"],"default":"box"},
            "sensor":{"type":"boolean","default":false},
            "friction":{"type":"number","minimum":0,"maximum":10,"default":0.6},
            "restitution":{"type":"number","minimum":0,"maximum":1,"default":0},
            "memberships":{"type":"integer","minimum":0,"maximum":4294967295u32,"default":4294967295u32},
            "filter":{"type":"integer","minimum":0,"maximum":4294967295u32,"default":4294967295u32}
        }
    }), validate_collider)?;
    Ok(())
}
