//! World-Y-up swept capsule movement. All mutable motor state is authored/checkpointed.
use crate::{BodyKind2d, Collider2d, ColliderShape2d, RigidBody2d, types::bounded};
use engine_core::{Component, EngineBuilder, Transform};
use rapier2d::{
    control::{CharacterAutostep, CharacterLength, KinematicCharacterController},
    prelude::Vector,
};
#[path = "character_motion.rs"]
mod motion;
#[path = "character_queries.rs"]
mod queries;
#[cfg(test)]
pub(crate) use motion::set_force_sequential_character_sweeps;
pub(crate) use motion::step;
pub(crate) use queries::CharacterQueryCache2d;
use serde::{Deserialize, Serialize};

pub const CHARACTER_CONTROLLER2D: &str = "engine.character_controller2d@1";
pub const CHARACTER_MOTOR2D: &str = "engine.character_motor2d@1";
/// Minimum active 2D character count before independent sweeps fan out across
/// the persistent worker pool with deterministic conflict resolution.
pub const PARALLEL_CHARACTER_THRESHOLD2D: usize = 8;
pub const MAX_CHARACTERS2D: usize = 64;

/// A contiguous horizontal one-way tile surface, identified by its first cell.
/// The map UUID and row-major cell stay meaningful across backend reconstruction.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TileSupport2d {
    pub entity: String,
    pub cell: [u32; 2],
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterController2d {
    pub max_speed: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    pub max_fall_speed: f32,
    pub max_slope_angle: f32,
    pub step_height: f32,
    pub ground_snap: f32,
    pub skin_width: f32,
}
impl Default for CharacterController2d {
    fn default() -> Self {
        Self {
            max_speed: 12.,
            jump_speed: 7.,
            gravity: 20.,
            max_fall_speed: 50.,
            max_slope_angle: std::f32::consts::FRAC_PI_4,
            step_height: 0.3,
            ground_snap: 0.15,
            skin_width: 0.02,
        }
    }
}
/// Write desired world-X velocity, jump and drop-through requests before physics2d.step.
/// Jump is consumed even when airborne; games own button-edge/buffering policy.
/// Remaining fields are observed outputs, not additional controls.
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterMotor2d {
    pub desired_velocity: f32,
    pub jump: bool,
    /// Consumed request to leave the current one-way support. Drop wins over jump.
    pub drop_through: bool,
    pub vertical_velocity: f32,
    pub grounded: bool,
    pub ground_normal: [f32; 2],
    pub applied_velocity: [f32; 2],
    /// Stable collider entity at the completed pose, including ordinary ground.
    pub support: Option<String>,
    /// First cell of a one-way tile run on `support`; absent for ordinary ground.
    pub support_tile: Option<[u32; 2]>,
    /// Only this tile run is ignored while dropping, not its entire map.
    pub ignored_tile: Option<TileSupport2d>,
    /// One-way platform ignored until the capsule clears its bottom or side.
    pub ignored_platform: Option<String>,
    /// An obstructed upward carrier passes through this rider until they separate.
    pub blocked_platform: Option<String>,
    /// Earliest swept moving-platform contact supplying this tick's push.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pushed_by: Option<String>,
    /// This tick's platform intent and swept result, in world meters.
    pub requested_carry: [f32; 2],
    pub applied_carry: [f32; 2],
    pub carry_blocked: bool,
}
pub(crate) fn validate_config(c: &CharacterController2d) -> Result<(), String> {
    if !bounded(c.max_speed, 0., 100.)
        || !bounded(c.jump_speed, 0., 100.)
        || !bounded(c.gravity, 0.01, 100.)
        || !bounded(c.max_fall_speed, 0.01, 100.)
        || !bounded(c.max_slope_angle, 0., 1.5)
        || !bounded(c.step_height, 0., 2.)
        || !bounded(c.ground_snap, 0., 2.)
        || !bounded(c.skin_width, 0.001, 0.2)
    {
        return Err("2D controller requires bounded speeds, positive gravity/skin, slope 0..1.5 radians and step/snap 0..2 meters".into());
    }
    Ok(())
}
pub(crate) fn validate_motor(m: &CharacterMotor2d) -> Result<(), String> {
    let valid_id = |id: &String| {
        id.len() == 36
            && id.bytes().enumerate().all(|(index, byte)| {
                if [8, 13, 18, 23].contains(&index) {
                    byte == b'-'
                } else {
                    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
                }
            })
    };
    let valid_cell = |cell: [u32; 2]| cell.iter().all(|coordinate| *coordinate < 128);
    if m.support_tile
        .is_some_and(|cell| !valid_cell(cell) || m.support.is_none() || !m.grounded)
        || m.ignored_tile.as_ref().is_some_and(|tile| {
            !valid_id(&tile.entity)
                || !valid_cell(tile.cell)
                || (m.support.as_ref() == Some(&tile.entity) && m.support_tile == Some(tile.cell))
        })
    {
        return Err("2D tile motor receipts require canonical map IDs and cell coordinates 0..127; tile support requires grounded support and cannot identify the ignored run".into());
    }
    if !m
        .support
        .iter()
        .chain(m.ignored_platform.iter())
        .chain(m.blocked_platform.iter())
        .chain(m.pushed_by.iter())
        .all(valid_id)
        || !m
            .requested_carry
            .iter()
            .chain(&m.applied_carry)
            .all(|v| bounded(*v, -100., 100.))
        || (m.support.is_some()
            && (!m.grounded || m.support == m.ignored_platform || m.support == m.blocked_platform))
        || m.carry_blocked
            != ((glam::Vec2::from_array(m.requested_carry)
                - glam::Vec2::from_array(m.applied_carry))
            .length_squared()
                > 1e-8)
        || !bounded(m.desired_velocity, -1000., 1000.)
        || !bounded(m.vertical_velocity, -1000., 1000.)
        || !m
            .applied_velocity
            .iter()
            .all(|v| bounded(*v, -1000., 1000.))
        || !m.ground_normal.iter().all(|v| bounded(*v, -1., 1.))
        || (m.grounded
            && (glam::Vec2::from_array(m.ground_normal).length_squared() - 1.).abs() > 0.001)
        || (!m.grounded && m.ground_normal != [0.; 2])
    {
        return Err("2D motor requires canonical support IDs, consistent carry receipts within +/-100 meters, bounded finite velocities, and unit grounded normal or zero airborne normal".into());
    }
    Ok(())
}
pub(crate) fn validate_geometry(
    c: &CharacterController2d,
    body: &RigidBody2d,
    collider: &Collider2d,
    transform: &Transform,
) -> Result<(), String> {
    validate_config(c)?;
    if body.kind != BodyKind2d::Kinematic
        || !body.lock_rotation
        || collider.shape != ColliderShape2d::Capsule
        || collider.sensor
    {
        return Err(
            "2D character requires a rotation-locked kinematic body and nonsensor capsule".into(),
        );
    }
    let up = glam::Quat::from_array(transform.rotation) * glam::Vec3::Y;
    if (up - glam::Vec3::Y).length_squared() > 1e-8
        || c.skin_width > transform.scale[0] * 0.25
        || c.step_height > transform.scale[1] * 0.5
    {
        return Err(
            "2D character must be world-upright; skin <= quarter diameter and step <= half height"
                .into(),
        );
    }
    Ok(())
}
fn controller(c: &CharacterController2d, diameter: f32) -> KinematicCharacterController {
    KinematicCharacterController {
        up: Vector::Y,
        offset: CharacterLength::Absolute(c.skin_width),
        max_slope_climb_angle: c.max_slope_angle,
        min_slope_slide_angle: c.max_slope_angle,
        autostep: (c.step_height > 0.).then_some(CharacterAutostep {
            max_height: CharacterLength::Absolute(c.step_height),
            min_width: CharacterLength::Absolute(diameter * 0.25),
            include_dynamic_bodies: false,
        }),
        snap_to_ground: (c.ground_snap > 0.).then_some(CharacterLength::Absolute(c.ground_snap)),
        ..Default::default()
    }
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    let mut controller = engine_model::parse_static_json(
        r#"{
        "requires":["engine.rigid_body2d@1","engine.collider2d@1","engine.character_motor2d@1","engine.transform3d@1"],
        "description":"Upright world-Y capsule controller. Distances in world meters, speeds m/s, slope radians. Sweeps exclude self/sensors and respect mutual collision masks. At most64 characters.",
        "fields":{
            "max_speed":{"type":"number","minimum":0,"maximum":100,"default":12},
            "jump_speed":{"type":"number","minimum":0,"maximum":100,"default":7},
            "gravity":{"type":"number","minimum":0.01,"maximum":100,"default":20},
            "max_fall_speed":{"type":"number","minimum":0.01,"maximum":100,"default":50},
            "max_slope_angle":{"type":"number","minimum":0,"maximum":1.5,"default":0},
            "step_height":{"type":"number","minimum":0,"maximum":2,"default":0.3},
            "ground_snap":{"type":"number","minimum":0,"maximum":2,"default":0.15},
            "skin_width":{"type":"number","minimum":0.001,"maximum":0.2,"default":0.02}
        }
    }"#,
    );
    controller["fields"]["max_slope_angle"]["default"] = std::f32::consts::FRAC_PI_4.into();
    builder.register_component::<CharacterController2d>(
        CHARACTER_CONTROLLER2D,
        controller,
        validate_config,
    )?;
    builder.register_component::<CharacterMotor2d>(
        CHARACTER_MOTOR2D,
        engine_model::parse_static_json(
            r#"{
        "requires":["engine.character_controller2d@1"],
        "entity_references":["/support","/ignored_platform","/blocked_platform","/pushed_by","/ignored_tile/entity"],
        "description":"Write desired_velocity world-X, jump and drop_through before physics2d.step. Requests consumed once; drop from a one-way support wins over jump. Game owns input edges. Other fields are checkpointed outputs: support UUID, ignored one-way platform or contiguous tile run, support_tile first-cell identity, obstructed upward carrier, requested/applied carry in world meters and carry_blocked. Applied velocity includes carry. Jump detaches without inherited platform velocity.",
        "fields":{
            "desired_velocity":{"type":"number","minimum":-1000,"maximum":1000,"default":0},
            "jump":{"type":"boolean","default":false},
            "drop_through":{"type":"boolean","default":false},
            "support":{"type":["string","null"],"default":null},
            "support_tile":{"type":["integer_array","null"],"length":2,"minimum":0,"maximum":127,"default":null},
            "ignored_tile":{"type":["object","null"],"fields":{"entity":{"type":"string"},"cell":{"type":"integer_array","length":2,"minimum":0,"maximum":127}},"default":null},
            "ignored_platform":{"type":["string","null"],"default":null},
            "blocked_platform":{"type":["string","null"],"default":null},
            "pushed_by":{"type":["string","null"],"default":null},
            "requested_carry":{"type":"number_array","length":2,"minimum":-100,"maximum":100,"default":[0,0]},
            "applied_carry":{"type":"number_array","length":2,"minimum":-100,"maximum":100,"default":[0,0]},
            "carry_blocked":{"type":"boolean","default":false},
            "vertical_velocity":{"type":"number","minimum":-1000,"maximum":1000,"default":0},
            "grounded":{"type":"boolean","default":false},
            "ground_normal":{"type":"number_array","length":2,"minimum":-1,"maximum":1,"default":[0,0]},
            "applied_velocity":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000,"default":[0,0]}
        }
    }"#,
        ),
        validate_motor,
    )?;
    Ok(())
}
