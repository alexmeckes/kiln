//! Independent 3D impulse joints. Joints live on their own scene entities
//! so prefab reference remapping and lifecycle changes use ordinary stable IDs.
use crate::{CHARACTER_CONTROLLER, COLLIDER, RIGID_BODY, RigidBody, finite_range};
use engine_core::physics_joints::{
    self, validate_body_ids, validate_break_threshold, validate_endpoints,
    validate_limits_and_motor, validate_rope, validate_scene_joints, validate_world_joints,
};
use engine_core::{Component, EngineBuilder, EngineWorld};
use engine_model::{Diagnostic, Scene};
use glam::Quat;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub use engine_core::physics_joints::{JointBreak, JointMotor, JointRope, MAX_PHYSICS_JOINTS};
pub type JointState = engine_core::physics_joints::JointState<3>;

pub const PHYSICS_JOINT: &str = "engine.physics_joint@1";
pub const JOINT_STATE: &str = "engine.physics_joint_state@1";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JointKind {
    Fixed,
    Revolute,
    Prismatic,
    Rope,
    Spherical,
}

/// A frame relative to a body's rigid pose, in metres, independently of its
/// collider/visual scale. +X is the free axis for hinges and sliders.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointFrame {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
}
impl Default for JointFrame {
    fn default() -> Self {
        Self {
            translation: [0.; 3],
            rotation: [0., 0., 0., 1.],
        }
    }
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PhysicsJoint {
    pub kind: JointKind,
    pub body_a: String,
    pub body_b: String,
    #[serde(default)]
    pub local_frame_a: JointFrame,
    #[serde(default)]
    pub local_frame_b: JointFrame,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default)]
    pub contacts_enabled: bool,
    #[serde(default)]
    pub limits: Option<[f32; 2]>,
    #[serde(default)]
    pub motor: Option<JointMotor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rope: Option<JointRope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub break_threshold: Option<JointBreak>,
}
fn enabled_default() -> bool {
    true
}

fn validate_frame(frame: &JointFrame) -> Result<(), String> {
    let rotation = Quat::from_array(frame.rotation);
    if !frame
        .translation
        .iter()
        .all(|v| finite_range(*v, -1000., 1000.))
        || !rotation.is_finite()
        || (rotation.length_squared() - 1.).abs() > 0.0001
    {
        return Err(
            "Joint frames require finite metre offsets within +/-1000 and unit quaternions".into(),
        );
    }
    Ok(())
}
pub(crate) fn validate_config(value: &PhysicsJoint) -> Result<(), String> {
    validate_body_ids(&value.body_a, &value.body_b)?;
    validate_frame(&value.local_frame_a)?;
    validate_frame(&value.local_frame_b)?;
    validate_rope(value.kind == JointKind::Rope, value.rope.as_ref())?;
    validate_break_threshold(value.break_threshold.as_ref())?;
    let bound = match value.kind {
        JointKind::Revolute => Some(std::f32::consts::PI),
        JointKind::Prismatic => Some(1000.),
        _ => None,
    };
    validate_limits_and_motor(bound, value.limits, value.motor.as_ref())
}
pub(crate) fn validate_status(value: &JointState) -> Result<(), String> {
    physics_joints::validate_status(value)
}

fn validate_joint_endpoints(
    id: &str,
    config: &PhysicsJoint,
    body: physics_joints::EndpointLookup<'_>,
    is_body: bool,
) -> Result<(), String> {
    validate_config(config)?;
    validate_endpoints(
        id,
        &config.body_a,
        &config.body_b,
        config.enabled,
        "An enabled physics joint requires at least one dynamic body",
        is_body,
        body,
    )
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    validate_scene_joints::<PhysicsJoint>(
        scene,
        PHYSICS_JOINT,
        RIGID_BODY,
        COLLIDER,
        CHARACTER_CONTROLLER,
        |value| {
            <RigidBody as serde::Deserialize>::deserialize(value)
                .ok()
                .map(|b| b.kind == "dynamic")
        },
        validate_joint_endpoints,
    )
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    validate_world_joints::<PhysicsJoint, RigidBody, crate::Collider, crate::CharacterController>(
        world,
        |body| body.kind == "dynamic",
        validate_joint_endpoints,
    )
}

fn frame_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "default": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1]},
        "fields": {
            "translation": {
                "type": "number_array", "length": 3,
                "minimum": -1000, "maximum": 1000
            },
            "rotation": {
                "type": "number_array", "length": 4,
                "description": "Unit XYZW quaternion; squared-length tolerance 0.0001."
            }
        }
    })
}
fn motor_schema() -> serde_json::Value {
    json!({
        "type": "object_or_null", "default": null,
        "description": "Force-based PD; zero stiffness is velocity control. At least one of stiffness/damping must be positive. Position targets with positive stiffness must lie inside limits.",
        "fields": {
            "target_position": {
                "type": "number",
                "description": "Hinge radians within [-pi,pi], or slider metres within [-1000,1000]."
            },
            "target_velocity": {"type": "number", "minimum": -1000, "maximum": 1000},
            "stiffness": {"type": "number", "minimum": 0, "maximum": 100000},
            "damping": {"type": "number", "minimum": 0, "maximum": 100000},
            "max_force": {"type": "number", "minimum": 0, "maximum": 1000000}
        }
    })
}
fn joint_schema() -> serde_json::Value {
    json!({
        "description": "Impulse constraint on an independent entity. Local frames use body-local metres, unaffected by collider/visual scale. Local +X is the hinge/slider free axis. Enabled joints require a dynamic endpoint; disabled joints may connect two kinematic bodies. Character controllers are excluded.",
        "entity_references": ["/body_a", "/body_b"],
        "limits": {"max_joints": MAX_PHYSICS_JOINTS},
        "lifecycle": "Schedule edits/removals before physics.step. A new joint on existing bodies may be added later with absent JointState; it is checkpointable pending initialization. Existing backend/config/status must agree at tick boundaries.",
        "fields": {
            "kind": {"type": "string", "enum": ["fixed", "revolute", "prismatic", "spherical", "rope"]},
            "body_a": {"type": "string", "format": "uuid"},
            "body_b": {"type": "string", "format": "uuid"},
            "local_frame_a": frame_schema(),
            "local_frame_b": frame_schema(),
            "enabled": {"type": "boolean", "default": true},
            "contacts_enabled": {"type": "boolean", "default": false},
            "limits": {
                "type": "number_array_or_null", "length": 2, "default": null,
                "description": "Ordered hinge radians within [-pi,pi], or slider metres within [-1000,1000]. Only hinge/slider."
            },
            "rope": {"type":"object_or_null","default":null,"fields":{"max_length":{"type":"number","minimum":0.001,"maximum":1000}}},
            "break_threshold": {"type":"object_or_null","default":null,"description":"Latch at either solver impulse threshold; repair_joint rearms explicitly.","fields":{"linear_impulse":{"type":"number","minimum":0.000001,"maximum":1000000},"angular_impulse":{"type":"number","minimum":0.000001,"maximum":1000000}}},
            "motor": motor_schema()
        }
    })
}
fn status_schema() -> serde_json::Value {
    json!({
        "scope": "runtime", "requires": [PHYSICS_JOINT],
        "description": "Derived after initialization and each completed step; impulse norms use per-axis peak row loads across substeps, including bias. Breaks latch until repair_joint. Rope position/velocity are radial distance/speed, error is excess length. Hinge position is principal signed twist radians (no turn count); slider position is metres. Velocity is relative about/along frame A +X. Slider anchor_error is transverse separation; others use full anchor distance. Fixed/spherical position and velocity are null.",
        "fields": {
            "position": {"type": "number_or_null"},
            "velocity": {"type": "number_or_null"},
            "anchor_error": {"type": "number", "minimum": 0},
            "enabled": {"type": "boolean"},
            "broken": {"type":"boolean"},
            "linear_impulse": {"type":"number","minimum":0},
            "angular_impulse": {"type":"number","minimum":0}
        }
    })
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<PhysicsJoint>(PHYSICS_JOINT, joint_schema(), validate_config)?;
    builder.register_component::<JointState>(JOINT_STATE, status_schema(), validate_status)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.physics.joints@1", validate_scene)?;
    Ok(())
}

/// Explicitly rearm an existing broken constraint before the physics step.
/// Does not move bodies; authored settings must match the reconciled joint.
pub fn repair_joint(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    crate::joints_backend::repair(world, id)
}
