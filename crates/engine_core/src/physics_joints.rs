//! Shared joint data types, validation, and status publication for 2D and 3D physics adapters.
use crate::{Component, EngineWorld};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const MAX_PHYSICS_JOINTS: usize = 1024;

/// Force-based PD motor. Zero stiffness selects velocity control.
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

/// Break latches after a completed solver tick reaches either impulse threshold.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointBreak {
    pub linear_impulse: f32,
    pub angular_impulse: f32,
}

/// Derived from the completed physics state.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointState<const D: u8> {
    pub position: Option<f32>,
    pub velocity: Option<f32>,
    pub anchor_error: f32,
    pub enabled: bool,
    pub broken: bool,
    pub linear_impulse: f32,
    pub angular_impulse: f32,
}

#[doc(hidden)]
pub fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
            }
        })
}

fn finite_range(v: f32, min: f32, max: f32) -> bool {
    v.is_finite() && (min..=max).contains(&v)
}

#[doc(hidden)]
pub fn validate_body_ids(body_a: &str, body_b: &str) -> Result<(), String> {
    if !valid_id(body_a) || !valid_id(body_b) || body_a == body_b {
        return Err("A physics joint requires two distinct lowercase UUID body references".into());
    }
    Ok(())
}

#[doc(hidden)]
pub fn validate_rope(is_rope: bool, rope: Option<&JointRope>) -> Result<(), String> {
    match (rope, is_rope) {
        (Some(rope), true) if finite_range(rope.max_length, 0.001, 1000.) => Ok(()),
        (None, false) => Ok(()),
        _ => Err("Only rope joints require rope.max_length in [0.001,1000] metres".into()),
    }
}

#[doc(hidden)]
pub fn validate_break_threshold(threshold: Option<&JointBreak>) -> Result<(), String> {
    if let Some(threshold) = threshold
        && [threshold.linear_impulse, threshold.angular_impulse]
            .iter()
            .any(|v| !finite_range(*v, 0.000001, 1_000_000.))
    {
        return Err(
            "Break thresholds require positive finite linear/angular impulse in [0.000001,1000000]"
                .into(),
        );
    }
    Ok(())
}

#[doc(hidden)]
pub fn validate_limits_and_motor(
    bound: Option<f32>,
    limits: Option<[f32; 2]>,
    motor: Option<&JointMotor>,
) -> Result<(), String> {
    let Some(bound) = bound else {
        if limits.is_some() || motor.is_some() {
            return Err("Only revolute and prismatic joints support limits or motors".into());
        }
        return Ok(());
    };
    if let Some([min, max]) = limits
        && (!finite_range(min, -bound, bound) || !finite_range(max, -bound, bound) || min > max)
    {
        return Err(format!(
            "Joint limits require ordered finite values within +/-{bound}"
        ));
    }
    if let Some(motor) = motor {
        if !finite_range(motor.target_position, -bound, bound)
            || !finite_range(motor.target_velocity, -1000., 1000.)
            || !finite_range(motor.stiffness, 0., 100_000.)
            || !finite_range(motor.damping, 0., 100_000.)
            || !finite_range(motor.max_force, 0., 1_000_000.)
            || (motor.stiffness == 0. && motor.damping == 0.)
        {
            return Err("Joint motor requires bounded finite targets, stiffness/damping in [0,100000] with at least one positive, and max_force in [0,1000000]".into());
        }
        if let Some([min, max]) = limits
            && motor.stiffness > 0.
            && !(min..=max).contains(&motor.target_position)
        {
            return Err("Position motor target must lie inside its joint limits".into());
        }
    }
    Ok(())
}

#[doc(hidden)]
pub fn validate_status<const D: u8>(value: &JointState<D>) -> Result<(), String> {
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

/// Summary of a candidate joint endpoint body for shared validation.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct EndpointInfo {
    pub is_dynamic: bool,
    pub has_collider: bool,
    pub is_character: bool,
}

/// Type alias for endpoint lookup callback used by joint validators.
#[doc(hidden)]
pub type EndpointLookup<'a> = &'a mut dyn FnMut(&str) -> Option<EndpointInfo>;

/// Validate joint endpoints using caller-provided [`EndpointInfo`].
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn validate_endpoints(
    id: &str,
    body_a: &str,
    body_b: &str,
    require_dynamic: bool,
    dynamic_error: &str,
    is_body: bool,
    body: EndpointLookup<'_>,
) -> Result<(), String> {
    if is_body || id == body_a || id == body_b {
        return Err("Physics joints live on independent entities, not on either rigid body".into());
    }
    let a = body(body_a).ok_or("Joint body_a is not an existing rigid body")?;
    let b = body(body_b).ok_or("Joint body_b is not an existing rigid body")?;
    if !a.has_collider || !b.has_collider {
        return Err("Both joint endpoints require colliders".into());
    }
    if a.is_character || b.is_character {
        return Err("Character-controller bodies cannot be joint endpoints".into());
    }
    if require_dynamic && !a.is_dynamic && !b.is_dynamic {
        return Err(dynamic_error.into());
    }
    Ok(())
}

#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn validate_scene_joints<J: DeserializeOwned>(
    scene: &Scene,
    joint_component: &str,
    body_component: &str,
    collider_component: &str,
    character_component: &str,
    is_dynamic_body: impl Fn(&serde_json::Value) -> Option<bool>,
    validate_joint: impl Fn(&str, &J, EndpointLookup<'_>, bool) -> Result<(), String>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let joints = scene
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            entity.components.get(joint_component).and_then(|value| {
                serde_json::from_value::<J>(value.clone())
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
        let mut lookup = |body_id: &str| {
            let entity = scene.entities.get(body_id)?;
            let is_dynamic = is_dynamic_body(entity.components.get(body_component)?)?;
            Some(EndpointInfo {
                is_dynamic,
                has_collider: entity.components.contains_key(collider_component),
                is_character: entity.components.contains_key(character_component),
            })
        };
        if let Err(message) = validate_joint(
            id,
            &joint,
            &mut lookup,
            entity.components.contains_key(body_component),
        ) {
            diagnostics.push(Diagnostic::new(
                "physics_joint",
                format!("/entities/{id}/components/{joint_component}"),
                message,
            ));
        }
    }
    diagnostics
}

#[doc(hidden)]
pub fn validate_world_joints<J, B, C, Ch>(
    world: &EngineWorld,
    is_dynamic: impl Fn(&B) -> bool,
    validate_joint: impl Fn(&str, &J, EndpointLookup<'_>, bool) -> Result<(), String>,
) -> Result<(), String>
where
    J: Component,
    B: Component,
    C: Component,
    Ch: Component,
{
    if !world.has_component_type::<J>() {
        return Ok(());
    }
    let has_character = world.has_component_type::<Ch>();
    let mut count = 0usize;
    for (view, joint) in world.iter_views_with::<J>() {
        count += 1;
        if count > MAX_PHYSICS_JOINTS {
            return Err(format!(
                "At most {MAX_PHYSICS_JOINTS} physics joints are supported"
            ));
        }
        let id = view.id();
        let mut lookup = |body_id: &str| {
            world.entity_view(body_id).and_then(|body_view| {
                body_view.get::<B>().map(|body| EndpointInfo {
                    is_dynamic: is_dynamic(body),
                    has_collider: body_view.get::<C>().is_some(),
                    is_character: has_character && body_view.get::<Ch>().is_some(),
                })
            })
        };
        validate_joint(id, joint, &mut lookup, view.get::<B>().is_some())
            .map_err(|error| format!("Physics joint {id}: {error}"))?;
    }
    Ok(())
}

fn same_opt_f32_bits(a: Option<f32>, b: Option<f32>) -> bool {
    a.map(f32::to_bits) == b.map(f32::to_bits)
}

#[doc(hidden)]
pub fn same_joint_state_bits<const D: u8>(a: &JointState<D>, b: &JointState<D>) -> bool {
    same_opt_f32_bits(a.position, b.position)
        && same_opt_f32_bits(a.velocity, b.velocity)
        && a.anchor_error.to_bits() == b.anchor_error.to_bits()
        && a.enabled == b.enabled
        && a.broken == b.broken
        && a.linear_impulse.to_bits() == b.linear_impulse.to_bits()
        && a.angular_impulse.to_bits() == b.angular_impulse.to_bits()
}

#[doc(hidden)]
pub fn publish_joint_states<const D: u8>(
    world: &mut EngineWorld,
    updates: Vec<(String, JointState<D>)>,
) -> Result<(), String> {
    for (id, state) in updates {
        world.insert(&id, state)?;
    }
    Ok(())
}

#[doc(hidden)]
pub fn validate_pending_joints<J: Component, const D: u8>(
    world: &EngineWorld,
    has_admitted: impl Fn(&str) -> bool,
) -> Result<(), String> {
    if world.has_component_type::<J>() {
        for (id, _) in world.iter::<J>() {
            // A newly spawned joint after the physics step has not influenced the
            // solver yet. Its *absent* status and handle are a coherent pending
            // state, preserved by restore and initialized on the next step.
            if !has_admitted(id) && world.get::<JointState<D>>(id).is_some() {
                return Err(format!(
                    "Pending physics joint {id} must not contain fabricated status"
                ));
            }
        }
    }
    Ok(())
}
