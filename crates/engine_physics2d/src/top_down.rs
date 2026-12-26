//! Top-down XY movement has no up direction, gravity, stairs or support carry.
//! Controls are world-space velocity, held by default or explicitly submitted for
//! one tick. The solver consumes one-tick intent and publishes a separate receipt.
use crate::{BodyKind2d, Collider2d, ColliderShape2d, RigidBody2d, types::bounded};
use engine_core::{Component, EngineBuilder, EngineWorld, Transform};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[path = "top_down_motion.rs"]
mod motion;
#[cfg(test)]
pub(crate) use motion::set_force_sequential_top_down_sweeps;
pub(crate) use motion::{TopDownQueryCache2d, complete, step};

pub const TOP_DOWN_CONTROLLER2D: &str = "engine.top_down_controller2d@1";
pub const TOP_DOWN_MOTOR2D: &str = "engine.top_down_motor2d@1";
/// Minimum active 2D top-down actor count before independent sweeps fan out
/// across the persistent worker pool with deterministic conflict resolution.
pub const PARALLEL_TOP_DOWN_THRESHOLD2D: usize = 8;
pub const MAX_TOP_DOWN_MOTORS2D: usize = 64;
pub const MAX_TOP_DOWN_SLIDES2D: usize = 8;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TopDownIntentMode2d {
    #[default]
    Held,
    Once,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TopDownController2d {
    /// Magnitude limit, in world meters/second. Diagonals do not move faster.
    pub max_speed: f32,
    /// Separation from solid geometry, in world meters, independent of parent scale.
    pub skin_width: f32,
    /// Bounded sweeps; unprocessed motion is discarded and reported on exhaustion.
    pub max_slide_iterations: u8,
}
impl Default for TopDownController2d {
    fn default() -> Self {
        Self {
            max_speed: 12.,
            skin_width: 0.02,
            max_slide_iterations: 4,
        }
    }
}

/// The completed fixed-tick result, including geometric obstruction. These are
/// outputs, not controls. Initial penetration stops motion instead of teleporting
/// or borrowing the platformer controller's depenetration/support policy.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TopDownReceipt2d {
    pub tick: u64,
    /// The mode physics actually consumed, before one-tick controls were cleared.
    pub intent_mode: TopDownIntentMode2d,
    pub start_position: [f32; 2],
    pub end_position: [f32; 2],
    /// Speed-limited desired movement for this tick, before collision sliding.
    pub requested_translation: [f32; 2],
    /// Actual solver end minus start; includes floating-point position rounding.
    pub applied_translation: [f32; 2],
    pub blocked: bool,
    pub started_overlapping: bool,
    pub iteration_limit_reached: bool,
    /// Sorted unique completed-world body UUIDs, retained as historical provenance
    /// even after a hit body leaves the world. These are not ownership references.
    pub hits: Vec<String>,
    pub hits_truncated: bool,
}

#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TopDownMotor2d {
    /// Held intent, in world XY meters/second; write before `physics2d.step`.
    pub desired_velocity: [f32; 2],
    pub intent_mode: TopDownIntentMode2d,
    /// Absent until the first movement step. Zero-delta reconciliation retains it.
    pub receipt: Option<TopDownReceipt2d>,
}

/// Set held XY intent. Zero explicitly stops it; no transform or solver is written.
pub fn set_top_down_velocity(
    world: &mut EngineWorld,
    id: &str,
    velocity: [f32; 2],
) -> Result<(), String> {
    set_intent(world, id, velocity, TopDownIntentMode2d::Held)
}

/// Submit XY velocity for exactly one physics tick. Physics clears the control
/// before publication, even when collision prevents all movement. A queued command
/// survives save/restore and zero-delta reconciliation until that tick executes.
pub fn submit_top_down_velocity_once(
    world: &mut EngineWorld,
    id: &str,
    velocity: [f32; 2],
) -> Result<(), String> {
    set_intent(world, id, velocity, TopDownIntentMode2d::Once)
}

fn set_intent(
    world: &mut EngineWorld,
    id: &str,
    velocity: [f32; 2],
    mode: TopDownIntentMode2d,
) -> Result<(), String> {
    if world.get::<TopDownController2d>(id).is_none() {
        return Err("Top-down velocity requires TopDownController2d".into());
    }
    if !velocity.iter().all(|v| bounded(*v, -1000., 1000.)) {
        let mut motor = world
            .get::<TopDownMotor2d>(id)
            .ok_or("Top-down velocity requires TopDownMotor2d")?
            .clone();
        motor.desired_velocity = velocity;
        motor.intent_mode = mode;
        return world.insert(id, motor);
    }
    {
        let motor = world
            .get::<TopDownMotor2d>(id)
            .ok_or("Top-down velocity requires TopDownMotor2d")?;
        if let Some(receipt) = &motor.receipt {
            validate_receipt(receipt)?;
        }
        if motor.desired_velocity[0].to_bits() == velocity[0].to_bits()
            && motor.desired_velocity[1].to_bits() == velocity[1].to_bits()
            && motor.intent_mode == mode
        {
            return Ok(());
        }
    }
    let motor = world.get_mut::<TopDownMotor2d>(id).unwrap();
    motor.desired_velocity = velocity;
    motor.intent_mode = mode;
    Ok(())
}

pub(crate) fn copy_receipt_into(dst: &mut TopDownReceipt2d, src: &TopDownReceipt2d) {
    dst.tick = src.tick;
    dst.intent_mode = src.intent_mode;
    dst.start_position = src.start_position;
    dst.end_position = src.end_position;
    dst.requested_translation = src.requested_translation;
    dst.applied_translation = src.applied_translation;
    dst.blocked = src.blocked;
    dst.started_overlapping = src.started_overlapping;
    dst.iteration_limit_reached = src.iteration_limit_reached;
    if dst.hits != src.hits {
        dst.hits.clone_from(&src.hits);
    }
    dst.hits_truncated = src.hits_truncated;
}

pub(crate) fn requested_translation(
    config: &TopDownController2d,
    velocity: [f32; 2],
    dt: f32,
) -> [f32; 2] {
    (glam::Vec2::from_array(velocity).clamp_length_max(config.max_speed) * dt).to_array()
}

pub(crate) fn validate_controller(config: &TopDownController2d) -> Result<(), String> {
    if !bounded(config.max_speed, 0.01, 100.)
        || !bounded(config.skin_width, 0.001, 0.2)
        || !(1..=MAX_TOP_DOWN_SLIDES2D as u8).contains(&config.max_slide_iterations)
    {
        return Err("Top-down controller requires speed 0.01..100 m/s, skin 0.001..0.2 m and 1..8 slide iterations".into());
    }
    Ok(())
}

pub(crate) fn is_blocked(receipt: &TopDownReceipt2d) -> bool {
    receipt.started_overlapping
        || receipt.iteration_limit_reached
        || (!receipt.hits.is_empty()
            && (glam::Vec2::from_array(receipt.requested_translation)
                - glam::Vec2::from_array(receipt.applied_translation))
            .length_squared()
                > 1e-8)
}

#[inline]
fn is_canonical_id(id: &String) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36
        || bytes[8] != b'-'
        || bytes[13] != b'-'
        || bytes[18] != b'-'
        || bytes[23] != b'-'
    {
        return false;
    }
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    bytes[..8].iter().all(|&b| hex(b))
        && bytes[9..13].iter().all(|&b| hex(b))
        && bytes[14..18].iter().all(|&b| hex(b))
        && bytes[19..23].iter().all(|&b| hex(b))
        && bytes[24..].iter().all(|&b| hex(b))
}

pub(crate) fn validate_receipt(receipt: &TopDownReceipt2d) -> Result<(), String> {
    if receipt.tick >= engine_core::MAX_TICK
        || !receipt
            .start_position
            .iter()
            .chain(&receipt.end_position)
            .all(|v| bounded(*v, -100000., 100000.))
        || !receipt
            .requested_translation
            .iter()
            .chain(&receipt.applied_translation)
            .all(|v| bounded(*v, -2., 2.))
        || receipt.applied_translation
            != (glam::Vec2::from_array(receipt.end_position)
                - glam::Vec2::from_array(receipt.start_position))
            .to_array()
        || receipt.blocked != is_blocked(receipt)
        || receipt.hits.len() > MAX_TOP_DOWN_SLIDES2D
        || !receipt.hits.iter().all(is_canonical_id)
        || !receipt.hits.windows(2).all(|pair| pair[0] < pair[1])
        || (receipt.hits_truncated
            && (!receipt.started_overlapping || receipt.hits.len() != MAX_TOP_DOWN_SLIDES2D))
        || (receipt.started_overlapping
            && (receipt.hits.is_empty() || receipt.applied_translation != [0.; 2]))
        || (receipt.started_overlapping && receipt.iteration_limit_reached)
        || (receipt.iteration_limit_reached && receipt.hits.is_empty())
    {
        return Err("Top-down receipt requires bounded tick/positions/motion, matching applied displacement and blocked status, and sorted canonical hit UUIDs".into());
    }
    Ok(())
}

pub(crate) fn validate_motor(motor: &TopDownMotor2d) -> Result<(), String> {
    if !motor
        .desired_velocity
        .iter()
        .all(|v| bounded(*v, -1000., 1000.))
    {
        return Err("Top-down intent requires finite XY velocity within +/-1000 m/s".into());
    }
    if let Some(receipt) = &motor.receipt {
        validate_receipt(receipt)?;
    }
    Ok(())
}

pub(crate) fn validate_geometry(
    config: &TopDownController2d,
    body: &RigidBody2d,
    collider: &Collider2d,
    transform: &Transform,
) -> Result<(), String> {
    validate_controller(config)?;
    if body.kind != BodyKind2d::Kinematic
        || !body.lock_rotation
        || collider.shape != ColliderShape2d::Circle
        || collider.sensor
        || config.skin_width > transform.scale[0] * 0.25
    {
        return Err("Top-down movement requires a rotation-locked kinematic nonsensor circle and skin <= quarter world diameter".into());
    }
    Ok(())
}

pub(crate) fn validate_membership_flags(
    has_controller: bool,
    has_motor: bool,
    has_other_authority: bool,
) -> Result<(), String> {
    if has_controller != has_motor {
        return Err("Top-down controller and motor require each other".into());
    }
    if has_controller && has_other_authority {
        return Err("Top-down movement cannot share an entity with platformer controllers/motors, character platforms or tile maps".into());
    }
    Ok(())
}

pub(crate) fn validate_membership(
    controller: &Option<TopDownController2d>,
    motor: &Option<TopDownMotor2d>,
    has_other_authority: bool,
) -> Result<(), String> {
    validate_membership_flags(controller.is_some(), motor.is_some(), has_other_authority)
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<TopDownController2d>(TOP_DOWN_CONTROLLER2D, json!({
        "requires":[crate::RIGID_BODY2D,crate::COLLIDER2D,TOP_DOWN_MOTOR2D,"engine.transform3d@1"],
        "description":"Swept circle motion in world XY, without gravity or platformer support. At most 64 motors. Solid one-way geometry remains solid from every direction. Exclusive with platformer controllers and moving-platform authority.",
        "fields":{
            "max_speed":{"type":"number","minimum":0.01,"maximum":100,"default":12},
            "skin_width":{"type":"number","minimum":0.001,"maximum":0.2,"default":0.02},
            "max_slide_iterations":{"type":"integer","minimum":1,"maximum":8,"default":4}
        }
    }), validate_controller)?;
    builder.register_component::<TopDownMotor2d>(TOP_DOWN_MOTOR2D, json!({
        "requires":[TOP_DOWN_CONTROLLER2D],
        "description":"World XY desired_velocity before physics2d.step. Held by default; Once is consumed and cleared inside physics before publication. Receipt records observed mode, requested and actual displacement, collision UUIDs, initial-overlap and slide-budget outcomes.",
        "fields":{
            "desired_velocity":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000,"default":[0,0]},
            "intent_mode":{"enum":["held","once"],"default":"held"},
            "receipt":{"type":["object","null"],"default":null,"fields":{
                "tick":{"type":"integer","minimum":0,"maximum":engine_core::MAX_TICK - 1},
                "intent_mode":{"enum":["held","once"]},
                "start_position":{"type":"number_array","length":2,"minimum":-100000,"maximum":100000},
                "end_position":{"type":"number_array","length":2,"minimum":-100000,"maximum":100000},
                "requested_translation":{"type":"number_array","length":2,"minimum":-2,"maximum":2},
                "applied_translation":{"type":"number_array","length":2,"minimum":-2,"maximum":2},
                "blocked":{"type":"boolean"},"started_overlapping":{"type":"boolean"},
                "iteration_limit_reached":{"type":"boolean"},
                "hits":{"type":"string_array","maxItems":MAX_TOP_DOWN_SLIDES2D},
                "hits_truncated":{"type":"boolean"}
            }}
        }
    }), validate_motor)?;
    builder.register_component_clock_fields::<TopDownMotor2d>(
        TOP_DOWN_MOTOR2D,
        engine_core::ClockFields::new(&["/receipt/tick"]),
    )?;
    Ok(())
}
