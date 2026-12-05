//! Authored impulse constraints. Joint entities are separate from their bodies,
//! so prefab reference remapping and lifecycle changes use ordinary stable IDs.
use crate::{CHARACTER_CONTROLLER2D, COLLIDER2D, RIGID_BODY2D, RigidBody2d};
use engine_core::{Component, EngineBuilder, EngineWorld};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};

pub const PHYSICS_JOINT2D: &str = "engine.physics_joint2d@1";
pub const JOINT_STATE2D: &str = "engine.physics_joint_state2d@1";
pub const MAX_PHYSICS_JOINTS2D: usize = 1024;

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

/// Force-based PD motor: set stiffness to zero for velocity-only control.
/// Torque is in Nm for a hinge; force is in N for a slider.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointMotor2d {
    pub target_position: f32,
    pub target_velocity: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub max_force: f32,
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

/// Hard maximum anchor distance; slack does not push bodies apart.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointRope2d {
    pub max_length: f32,
}

/// Peak-substep solver impulse thresholds (N s and N m s).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointBreak2d {
    pub linear_impulse: f32,
    pub angular_impulse: f32,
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

/// Derived from the completed physics state. Hinge position is a signed
/// principal angle in [-pi, pi], not a revolution counter. Slider anchor_error
/// excludes its free-axis separation; spring reports absolute rest-length error.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointState2d {
    pub position: Option<f32>,
    pub velocity: Option<f32>,
    pub anchor_error: f32,
    pub enabled: bool,
    pub broken: bool,
    pub linear_impulse: f32,
    pub angular_impulse: f32,
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
            }
        })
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
    if !valid_id(&value.body_a) || !valid_id(&value.body_b) || value.body_a == value.body_b {
        return Err("A physics joint requires two distinct lowercase UUID body references".into());
    }
    validate_frame(&value.local_frame_a)?;
    validate_frame(&value.local_frame_b)?;
    match (&value.rope, value.kind) {
        (Some(rope), JointKind2d::Rope)
            if rope.max_length.is_finite() && (0.001..=1000.).contains(&rope.max_length) => {}
        (None, kind) if kind != JointKind2d::Rope => {}
        _ => return Err("Only rope joints require rope.max_length in [0.001,1000] metres".into()),
    }
    if let Some(threshold) = &value.break_threshold
        && [threshold.linear_impulse, threshold.angular_impulse]
            .iter()
            .any(|v| !v.is_finite() || !(0.000001..=1_000_000.).contains(v))
    {
        return Err(
            "Break thresholds require positive finite linear/angular impulse in [0.000001,1000000]"
                .into(),
        );
    }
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
        JointKind2d::Revolute => std::f32::consts::PI,
        JointKind2d::Prismatic => 1000.,
        _ => {
            if value.limits.is_some() || value.motor.is_some() {
                return Err("Only revolute and prismatic joints support limits or motors".into());
            }
            return Ok(());
        }
    };
    if let Some([min, max]) = value.limits
        && (!crate::types::bounded(min, -bound, bound)
            || !crate::types::bounded(max, -bound, bound)
            || min > max)
    {
        return Err(format!(
            "Joint limits require ordered finite values within +/-{bound}"
        ));
    }
    if let Some(motor) = &value.motor {
        if !crate::types::bounded(motor.target_position, -bound, bound)
            || !crate::types::bounded(motor.target_velocity, -1000., 1000.)
            || !crate::types::bounded(motor.stiffness, 0., 100_000.)
            || !crate::types::bounded(motor.damping, 0., 100_000.)
            || !crate::types::bounded(motor.max_force, 0., 1_000_000.)
            || (motor.stiffness == 0. && motor.damping == 0.)
        {
            return Err("Joint motor requires bounded finite targets, stiffness/damping in [0,100000] with at least one positive, and max_force in [0,1000000]".into());
        }
        if let Some([min, max]) = value.limits
            && motor.stiffness > 0.
            && !(min..=max).contains(&motor.target_position)
        {
            return Err("Position motor target must lie inside its joint limits".into());
        }
    }
    Ok(())
}
pub(crate) fn validate_status(value: &JointState2d) -> Result<(), String> {
    if [value.linear_impulse, value.angular_impulse]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.)
        || (value.broken && value.enabled)
        || !value.anchor_error.is_finite()
        || value.anchor_error < 0.
        || value.position.is_some() != value.velocity.is_some()
        || value.position.is_some_and(|v| !v.is_finite())
        || value.velocity.is_some_and(|v| !v.is_finite())
    {
        Err("Joint status requires finite position/velocity pairs and nonnegative finite anchor error".into())
    } else {
        Ok(())
    }
}

fn validate_endpoints(
    id: &str,
    config: &PhysicsJoint2d,
    mut body: impl FnMut(&str) -> Option<(crate::BodyKind2d, bool, bool)>,
    is_body: bool,
) -> Result<(), String> {
    validate_config(config)?;
    if is_body || id == config.body_a || id == config.body_b {
        return Err("Physics joints live on independent entities, not on either rigid body".into());
    }
    let a = body(&config.body_a).ok_or("Joint body_a is not an existing rigid body")?;
    let b = body(&config.body_b).ok_or("Joint body_b is not an existing rigid body")?;
    if !a.1 || !b.1 {
        return Err("Both joint endpoints require colliders".into());
    }
    if a.2 || b.2 {
        return Err("Character-controller bodies cannot be joint endpoints".into());
    }
    if a.0 != crate::BodyKind2d::Dynamic && b.0 != crate::BodyKind2d::Dynamic {
        return Err("A physics joint requires at least one dynamic body".into());
    }
    Ok(())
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
    let joints = scene
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            entity.components.get(PHYSICS_JOINT2D).and_then(|value| {
                serde_json::from_value::<PhysicsJoint2d>(value.clone())
                    .ok()
                    .map(|joint| (id, entity, joint))
            })
        })
        .collect::<Vec<_>>();
    if joints.len() > MAX_PHYSICS_JOINTS2D {
        diagnostics.push(Diagnostic::new(
            "physics_joint_capacity",
            "/entities",
            format!("At most {MAX_PHYSICS_JOINTS2D} physics joints are supported"),
        ));
    }
    for (id, entity, joint) in joints {
        let result = validate_endpoints(
            id,
            &joint,
            |body_id| {
                let entity = scene.entities.get(body_id)?;
                let body: RigidBody2d =
                    serde_json::from_value(entity.components.get(RIGID_BODY2D)?.clone()).ok()?;
                Some((
                    body.kind,
                    entity.components.contains_key(COLLIDER2D),
                    entity.components.contains_key(CHARACTER_CONTROLLER2D),
                ))
            },
            entity.components.contains_key(RIGID_BODY2D),
        );
        if let Err(message) = result {
            diagnostics.push(Diagnostic::new(
                "physics_joint",
                format!("/entities/{id}/components/{PHYSICS_JOINT2D}"),
                message,
            ));
        }
    }
    diagnostics
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if world.iter::<PhysicsJoint2d>().count() > MAX_PHYSICS_JOINTS2D {
        return Err(format!(
            "At most {MAX_PHYSICS_JOINTS2D} physics joints are supported"
        ));
    }
    for (id, _) in world.iter::<JointState2d>() {
        if world.get::<PhysicsJoint2d>(id).is_none() {
            return Err("2D joint state requires a joint component".into());
        }
    }
    for (id, joint) in world.iter::<PhysicsJoint2d>() {
        validate_endpoints(
            id,
            joint,
            |body_id| {
                world.get::<RigidBody2d>(body_id).map(|body| {
                    (
                        body.kind,
                        world.get::<crate::Collider2d>(body_id).is_some(),
                        world.get::<crate::CharacterController2d>(body_id).is_some(),
                    )
                })
            },
            world.get::<RigidBody2d>(id).is_some(),
        )
        .map_err(|error| format!("Physics joint {id}: {error}"))?;
    }
    Ok(())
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
