//! Independent 2D impulse joints. Joints live on their own scene entities
//! so prefab reference remapping and lifecycle changes use ordinary stable IDs.
use crate::{CHARACTER_CONTROLLER2D, COLLIDER2D, RIGID_BODY2D, RigidBody2d};
use engine_core::physics_joints::{
    self, validate_body_ids, validate_break_threshold, validate_endpoints,
    validate_limits_and_motor, validate_rope, validate_scene_joints, validate_world_joints,
};
use engine_core::{Component, EngineBuilder, EngineWorld};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};

pub type JointMotor2d = engine_core::physics_joints::JointMotor;
pub type JointRope2d = engine_core::physics_joints::JointRope;
pub type JointBreak2d = engine_core::physics_joints::JointBreak;
pub type JointState2d = engine_core::physics_joints::JointState<2>;

pub const PHYSICS_JOINT2D: &str = "engine.physics_joint2d@1";
pub const JOINT_STATE2D: &str = "engine.physics_joint_state2d@1";
pub const MAX_PHYSICS_JOINTS2D: usize = engine_core::physics_joints::MAX_PHYSICS_JOINTS;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JointKind2d {
    Fixed,
    Revolute,
    Prismatic,
    Rope,
    Spring,
}

/// A frame relative to a body's rigid pose, in metres, independently of its
/// collider/visual scale. Rotation is radians about Z; +X is the slider axis.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointFrame2d {
    pub translation: [f32; 2],
    pub rotation: f32,
}
impl Default for JointFrame2d {
    fn default() -> Self {
        Self {
            translation: [0.; 2],
            rotation: 0.,
        }
    }
}

/// A force-limited soft distance spring. It does not lock relative rotation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointSpring2d {
    pub rest_length: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub max_force: f32,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PhysicsJoint2d {
    pub kind: JointKind2d,
    pub body_a: String,
    pub body_b: String,
    #[serde(default)]
    pub local_frame_a: JointFrame2d,
    #[serde(default)]
    pub local_frame_b: JointFrame2d,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default)]
    pub contacts_enabled: bool,
    #[serde(default)]
    pub limits: Option<[f32; 2]>,
    #[serde(default)]
    pub motor: Option<JointMotor2d>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rope: Option<JointRope2d>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub break_threshold: Option<JointBreak2d>,
    #[serde(default)]
    pub spring: Option<JointSpring2d>,
}
fn enabled_default() -> bool {
    true
}

fn validate_frame(frame: &JointFrame2d) -> Result<(), String> {
    if !frame
        .translation
        .iter()
        .all(|v| crate::types::bounded(*v, -1000., 1000.))
        || !crate::types::bounded(frame.rotation, -std::f32::consts::PI, std::f32::consts::PI)
    {
        return Err("2D joint frames require offsets within +/-1000 metres and rotation within +/-pi radians".into());
    }
    Ok(())
}
pub(crate) fn validate_config(value: &PhysicsJoint2d) -> Result<(), String> {
    validate_body_ids(&value.body_a, &value.body_b)?;
    validate_frame(&value.local_frame_a)?;
    validate_frame(&value.local_frame_b)?;
    validate_rope(value.kind == JointKind2d::Rope, value.rope.as_ref())?;
    validate_break_threshold(value.break_threshold.as_ref())?;
    match (&value.spring, value.kind) {
        (Some(spring), JointKind2d::Spring) => {
            if !crate::types::bounded(spring.rest_length, 0.001, 1000.)
                || !crate::types::bounded(spring.stiffness, 0.001, 100_000.)
                || !crate::types::bounded(spring.damping, 0., 100_000.)
                || !crate::types::bounded(spring.max_force, 0., 1_000_000.)
            {
                return Err("2D spring requires bounded positive rest length/stiffness and nonnegative damping/max_force".into());
            }
        }
        (None, JointKind2d::Spring) => return Err("Spring joint requires spring parameters".into()),
        (Some(_), _) => return Err("Only spring joints accept spring parameters".into()),
        (None, _) => {}
    }
    let bound = match value.kind {
        JointKind2d::Revolute => Some(std::f32::consts::PI),
        JointKind2d::Prismatic => Some(1000.),
        _ => None,
    };
    validate_limits_and_motor(bound, value.limits, value.motor.as_ref())
}
pub(crate) fn validate_status(value: &JointState2d) -> Result<(), String> {
    physics_joints::validate_status(value)
}

fn validate_joint_endpoints(
    id: &str,
    config: &PhysicsJoint2d,
    body: physics_joints::EndpointLookup<'_>,
    is_body: bool,
) -> Result<(), String> {
    validate_config(config)?;
    validate_endpoints(
        id,
        &config.body_a,
        &config.body_b,
        true,
        "A physics joint requires at least one dynamic body",
        is_body,
        body,
    )
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (id, entity) in &scene.entities {
        if entity.components.contains_key(JOINT_STATE2D)
            && !entity.components.contains_key(PHYSICS_JOINT2D)
        {
            diagnostics.push(Diagnostic::new(
                "physics2d_joint_state",
                format!("/entities/{id}/components/{JOINT_STATE2D}"),
                "2D joint state requires a joint component",
            ));
        }
    }
    diagnostics.extend(validate_scene_joints::<PhysicsJoint2d>(
        scene,
        PHYSICS_JOINT2D,
        RIGID_BODY2D,
        COLLIDER2D,
        CHARACTER_CONTROLLER2D,
        |value| {
            <RigidBody2d as serde::Deserialize>::deserialize(value)
                .ok()
                .map(|b| b.kind == crate::BodyKind2d::Dynamic)
        },
        validate_joint_endpoints,
    ));
    diagnostics
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    for (id, _) in world.iter::<JointState2d>() {
        if world.get::<PhysicsJoint2d>(id).is_none() {
            return Err("2D joint state requires a joint component".into());
        }
    }
    validate_world_joints::<
        PhysicsJoint2d,
        RigidBody2d,
        crate::Collider2d,
        crate::CharacterController2d,
    >(
        world,
        |body| body.kind == crate::BodyKind2d::Dynamic,
        validate_joint_endpoints,
    )
}

fn frame_schema() -> serde_json::Value {
    let mut frame = engine_model::parse_static_json(
        r#"{"type":"object","default":{"translation":[0,0],"rotation":0},"fields":{"translation":{"type":"number_array","length":2,"minimum":-1000,"maximum":1000},"rotation":{"type":"number","minimum":0,"maximum":0,"description":"Body-local radians about Z; independent of collider scale."}}}"#,
    );
    frame["fields"]["rotation"]["minimum"] = (-std::f32::consts::PI).into();
    frame["fields"]["rotation"]["maximum"] = std::f32::consts::PI.into();
    frame
}
fn motor_schema() -> serde_json::Value {
    engine_model::parse_static_json(
        r#"{"type":"object_or_null","default":null,"description":"Force-based PD; zero stiffness selects velocity control. At least one gain positive; position target inside limits when stiffness positive.","fields":{"target_position":{"type":"number","description":"Hinge radians within +/-pi, slider metres within +/-1000."},"target_velocity":{"type":"number","minimum":-1000,"maximum":1000},"stiffness":{"type":"number","minimum":0,"maximum":100000},"damping":{"type":"number","minimum":0,"maximum":100000},"max_force":{"type":"number","minimum":0,"maximum":1000000}}}"#,
    )
}
fn joint_schema() -> serde_json::Value {
    const _: () = assert!(MAX_PHYSICS_JOINTS2D == 1024);
    let mut joint = engine_model::parse_static_json(
        r#"{
        "description":"2D impulse joint on a separate entity. At least one dynamic endpoint; no characters. Frames in body-local metres, unaffected by scale. Hinge turns about Z; slider moves on frame A +X; spring controls anchor distance and leaves rotation free.",
        "entity_references":["/body_a","/body_b"], "limits":{"max_joints":1024},
        "lifecycle":"Schedule edits/removals before physics2d.step. New joints on existing bodies may be added later with no JointState2d; pending admission is checkpointed.",
        "fields":{
            "kind":{"type":"string","enum":["fixed","revolute","prismatic","rope","spring"]},
            "body_a":{"type":"string","format":"uuid"},"body_b":{"type":"string","format":"uuid"},
            "local_frame_a":null,"local_frame_b":null,
            "enabled":{"type":"boolean","default":true},"contacts_enabled":{"type":"boolean","default":false},
            "limits":{"type":"number_array_or_null","length":2,"default":null,"description":"Hinge ordered radians within +/-pi; slider ordered metres within +/-1000. Fixed and spring joints reject limits."},
            "rope":{"type":"object_or_null","default":null,"fields":{"max_length":{"type":"number","minimum":0.001,"maximum":1000}},"description":"Required only for rope joints; slack until maximum anchor separation."},
            "break_threshold":{"type":"object_or_null","default":null,"fields":{"linear_impulse":{"type":"number","minimum":0.000001,"maximum":1000000},"angular_impulse":{"type":"number","minimum":0.000001,"maximum":1000000}},"description":"Latch broken after a completed solver tick reaches either threshold; repair_joint explicitly rearms."},
            "motor":null,
            "spring":{"type":"object_or_null","default":null,"description":"Required only for spring joints; soft distance spring, not a hard rope limit.","fields":{
                "rest_length":{"type":"number","minimum":0.001,"maximum":1000},
                "stiffness":{"type":"number","minimum":0.001,"maximum":100000},
                "damping":{"type":"number","minimum":0,"maximum":100000},
                "max_force":{"type":"number","minimum":0,"maximum":1000000}}}
        }
    }"#,
    );
    let frame = frame_schema();
    joint["fields"]["local_frame_a"] = frame.clone();
    joint["fields"]["local_frame_b"] = frame;
    joint["fields"]["motor"] = motor_schema();
    joint
}
fn status_schema() -> serde_json::Value {
    engine_model::parse_static_json(
        r#"{"scope":"runtime","requires":["engine.physics_joint2d@1"],"description":"Completed solver observation; impulse norms use per-axis peak row loads across substeps, including bias. Breaks latch until repair_joint. Hinge principal relative radians (not turns); slider signed metres; spring distance metres. Velocity is derivative of position. Fixed position/velocity are null. Anchor error is distance (hinge/fixed), transverse separation (slider), absolute rest-length error (spring); does not measure angular error or force.","fields":{"position":{"type":"number_or_null"},"velocity":{"type":"number_or_null"},"anchor_error":{"type":"number","minimum":0},"enabled":{"type":"boolean"},"broken":{"type":"boolean"},"linear_impulse":{"type":"number","minimum":0},"angular_impulse":{"type":"number","minimum":0}}}"#,
    )
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<PhysicsJoint2d>(
        PHYSICS_JOINT2D,
        joint_schema(),
        validate_config,
    )?;
    builder.register_component::<JointState2d>(JOINT_STATE2D, status_schema(), validate_status)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.physics2d.joints@1", validate_scene)?;
    Ok(())
}

/// Explicitly rearm an existing broken constraint before the physics step.
/// Does not move bodies; authored settings must match the reconciled joint.
pub fn repair_joint(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    crate::joints_backend::repair(world, id)
}
