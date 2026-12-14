//! Authored impulse constraints. Joint entities are separate from their bodies,
//! so prefab reference remapping and lifecycle changes use ordinary stable IDs.
use crate::{CHARACTER_CONTROLLER, COLLIDER, RIGID_BODY, RigidBody, finite_range};
use engine_core::{Component, EngineBuilder, EngineWorld};
use engine_model::{Diagnostic, Scene};
use glam::Quat;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const PHYSICS_JOINT: &str = "engine.physics_joint@1";
pub const JOINT_STATE: &str = "engine.physics_joint_state@1";
pub const MAX_PHYSICS_JOINTS: usize = 1024;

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

/// Force-based PD motor: set stiffness to zero for velocity-only control.
/// Torque is in Nm for a hinge; force is in N for a slider.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointMotor {
    pub target_position: f32,
    pub target_velocity: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub max_force: f32,
}

/// Hard maximum anchor distance; slack does not push bodies apart.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointRope {
    pub max_length: f32,
}

/// Peak-substep solver impulse thresholds (N s and N m s).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointBreak {
    pub linear_impulse: f32,
    pub angular_impulse: f32,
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

/// Derived from the completed physics state. Hinge position is a signed
/// principal twist in [-pi, pi], not a revolution counter. Slider anchor_error
/// excludes its free-axis separation; all other kinds report anchor distance.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointState {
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
    if !valid_id(&value.body_a) || !valid_id(&value.body_b) || value.body_a == value.body_b {
        return Err("A physics joint requires two distinct lowercase UUID body references".into());
    }
    validate_frame(&value.local_frame_a)?;
    validate_frame(&value.local_frame_b)?;
    match (&value.rope, value.kind) {
        (Some(rope), JointKind::Rope)
            if rope.max_length.is_finite() && (0.001..=1000.).contains(&rope.max_length) => {}
        (None, kind) if kind != JointKind::Rope => {}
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
    let bound = match value.kind {
        JointKind::Revolute => std::f32::consts::PI,
        JointKind::Prismatic => 1000.,
        _ => {
            if value.limits.is_some() || value.motor.is_some() {
                return Err("Only revolute and prismatic joints support limits or motors".into());
            }
            return Ok(());
        }
    };
    if let Some([min, max]) = value.limits
        && (!finite_range(min, -bound, bound) || !finite_range(max, -bound, bound) || min > max)
    {
        return Err(format!(
            "Joint limits require ordered finite values within +/-{bound}"
        ));
    }
    if let Some(motor) = &value.motor {
        if !finite_range(motor.target_position, -bound, bound)
            || !finite_range(motor.target_velocity, -1000., 1000.)
            || !finite_range(motor.stiffness, 0., 100_000.)
            || !finite_range(motor.damping, 0., 100_000.)
            || !finite_range(motor.max_force, 0., 1_000_000.)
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
pub(crate) fn validate_status(value: &JointState) -> Result<(), String> {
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
    config: &PhysicsJoint,
    mut body: impl FnMut(&str) -> Option<(String, bool, bool)>,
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
    if config.enabled && a.0 != "dynamic" && b.0 != "dynamic" {
        return Err("An enabled physics joint requires at least one dynamic body".into());
    }
    Ok(())
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let joints = scene
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            entity.components.get(PHYSICS_JOINT).and_then(|value| {
                serde_json::from_value::<PhysicsJoint>(value.clone())
                    .ok()
                    .map(|joint| (id, entity, joint))
            })
        })
        .collect::<Vec<_>>();
    if joints.len() > MAX_PHYSICS_JOINTS {
        diagnostics.push(Diagnostic::new(
            "physics_joint_capacity",
            "/entities",
            format!("At most {MAX_PHYSICS_JOINTS} physics joints are supported"),
        ));
    }
    for (id, entity, joint) in joints {
        let result = validate_endpoints(
            id,
            &joint,
            |body_id| {
                let entity = scene.entities.get(body_id)?;
                let body: RigidBody =
                    serde_json::from_value(entity.components.get(RIGID_BODY)?.clone()).ok()?;
                Some((
                    body.kind,
                    entity.components.contains_key(COLLIDER),
                    entity.components.contains_key(CHARACTER_CONTROLLER),
                ))
            },
            entity.components.contains_key(RIGID_BODY),
        );
        if let Err(message) = result {
            diagnostics.push(Diagnostic::new(
                "physics_joint",
                format!("/entities/{id}/components/{PHYSICS_JOINT}"),
                message,
            ));
        }
    }
    diagnostics
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<PhysicsJoint>() {
        return Ok(());
    }
    let has_character = world.has_component_type::<crate::CharacterController>();
    let mut count = 0usize;
    for (view, joint) in world.iter_views_with::<PhysicsJoint>() {
        count += 1;
        if count > MAX_PHYSICS_JOINTS {
            return Err(format!(
                "At most {MAX_PHYSICS_JOINTS} physics joints are supported"
            ));
        }
        let id = view.id();
        validate_endpoints(
            id,
            joint,
            |body_id| {
                world.entity_view(body_id).and_then(|body_view| {
                    body_view.get::<RigidBody>().map(|body| {
                        (
                            body.kind.clone(),
                            body_view.get::<crate::Collider>().is_some(),
                            has_character
                                && body_view.get::<crate::CharacterController>().is_some(),
                        )
                    })
                })
            },
            view.get::<RigidBody>().is_some(),
        )
        .map_err(|error| format!("Physics joint {id}: {error}"))?;
    }
    Ok(())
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
