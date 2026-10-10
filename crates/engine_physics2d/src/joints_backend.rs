//! Reconcile engine-owned constraints with Rapier without throwing away warm
//! starts on unchanged ticks. Backend handles never enter authored components.
use crate::joints::{
    self, JointFrame2d, JointKind2d, JointState2d, MAX_PHYSICS_JOINTS2D, PhysicsJoint2d,
};
use crate::state::PhysicsState;
use engine_core::EngineWorld;
use glam::Vec2;
use rapier2d::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JointLink {
    handle: ImpulseJointHandle,
    config: PhysicsJoint2d,
}

fn local_pose(frame: &JointFrame2d) -> Pose {
    Pose::from_parts(
        Vector::from_array(frame.translation),
        Rotation::from_angle(frame.rotation),
    )
}
fn joint_data(config: &PhysicsJoint2d) -> GenericJoint {
    let axes = match config.kind {
        JointKind2d::Fixed => JointAxesMask::LOCKED_FIXED_AXES,
        JointKind2d::Revolute => JointAxesMask::LOCKED_REVOLUTE_AXES,
        JointKind2d::Prismatic => JointAxesMask::LOCKED_PRISMATIC_AXES,
        JointKind2d::Spring => JointAxesMask::empty(),
    };
    let mut data = GenericJointBuilder::new(axes).build();
    if let Some(spring) = &config.spring {
        data = SpringJointBuilder::new(spring.rest_length, spring.stiffness, spring.damping)
            .build()
            .into();
        data.set_motor_max_force(JointAxis::LinX, spring.max_force);
    }
    data.set_local_frame1(local_pose(&config.local_frame_a));
    data.set_local_frame2(local_pose(&config.local_frame_b));
    data.set_enabled(config.enabled);
    data.set_contacts_enabled(config.contacts_enabled);
    let axis = match config.kind {
        JointKind2d::Revolute => Some(JointAxis::AngX),
        JointKind2d::Prismatic => Some(JointAxis::LinX),
        _ => None,
    };
    if let Some(axis) = axis {
        if let Some(limits) = config.limits {
            data.set_limits(axis, limits);
        }
        if let Some(motor) = &config.motor {
            data.set_motor_model(axis, MotorModel::ForceBased);
            data.set_motor(
                axis,
                motor.target_position,
                motor.target_velocity,
                motor.stiffness,
                motor.damping,
            );
            data.set_motor_max_force(axis, motor.max_force);
        }
    }
    data
}

/// Validate exactly the authored/configuration portion. Impulses belong to the
/// solver and must be finite, but must not be reset or compared to fresh zeros.
fn validate_data(actual: &GenericJoint, expected: &GenericJoint) -> Result<(), String> {
    let mut configuration = *actual;
    for limit in &mut configuration.limits {
        if !limit.impulse.is_finite() {
            return Err("Physics checkpoint has a nonfinite joint limit impulse".into());
        }
        limit.impulse = 0.;
    }
    for motor in &mut configuration.motors {
        if !motor.impulse.is_finite() {
            return Err("Physics checkpoint has a nonfinite joint motor impulse".into());
        }
        motor.impulse = 0.;
    }
    if &configuration != expected {
        return Err(
            "Physics checkpoint joint configuration disagrees with its authored cache".into(),
        );
    }
    Ok(())
}

pub(crate) fn validate_backend(physics: &PhysicsState) -> Result<(), String> {
    if physics.joints.len() > MAX_PHYSICS_JOINTS2D
        || physics.world.impulse_joints.len() != physics.joints.len()
        || physics.world.multibody_joints.iter().next().is_some()
    {
        return Err(
            "Physics checkpoint joint membership mismatch or unsupported multibody joints".into(),
        );
    }
    let mut handles = BTreeSet::new();
    for (id, link) in &physics.joints {
        joints::validate_config(&link.config)?;
        if !handles.insert(link.handle.into_raw_parts()) {
            return Err("Physics checkpoint contains duplicate joint handles".into());
        }
        let a = physics
            .links
            .get(&link.config.body_a)
            .ok_or("Missing joint body_a backend")?;
        let b = physics
            .links
            .get(&link.config.body_b)
            .ok_or("Missing joint body_b backend")?;
        let joint = physics
            .world
            .impulse_joints
            .get(link.handle)
            .ok_or("Missing physics joint handle")?;
        if joint.body1() != a.body || joint.body2() != b.body {
            return Err(format!(
                "Physics joint {id} backend endpoints disagree with its stable references"
            ));
        }
        if !joint.impulses.is_finite() {
            return Err("Physics checkpoint has a nonfinite joint impulse".into());
        }
        validate_data(&joint.data, &joint_data(&link.config))?;
    }
    Ok(())
}

/// Called after *all* bodies reconcile. Replacing a body removes its Rapier
/// joints automatically, so a surviving authored link must bind new handles.
pub(crate) fn reconcile(world: &mut EngineWorld) -> Result<(), String> {
    joints::validate_world(world)?;
    let desired: BTreeMap<_, _> = world
        .query::<PhysicsJoint2d>()
        .into_iter()
        .map(|id| {
            let config = world.get::<PhysicsJoint2d>(&id).unwrap().clone();
            (id, config)
        })
        .collect();
    let physics = world
        .resource_mut::<PhysicsState>()
        .ok_or("Missing physics state")?;
    let removed = physics
        .joints
        .keys()
        .filter(|id| !desired.contains_key(*id))
        .cloned()
        .collect::<Vec<_>>();
    for id in removed {
        let link = physics.joints.remove(&id).unwrap();
        physics.world.impulse_joints.remove(link.handle, true);
    }
    for (id, config) in desired {
        let a = physics
            .links
            .get(&config.body_a)
            .ok_or("Missing joint body_a after reconciliation")?
            .body;
        let b = physics
            .links
            .get(&config.body_b)
            .ok_or("Missing joint body_b after reconciliation")?
            .body;
        let existing = physics.joints.get(&id).and_then(|link| {
            physics
                .world
                .impulse_joints
                .get(link.handle)
                .filter(|joint| joint.body1() == a && joint.body2() == b)
                .map(|_| (link.handle, link.config.clone()))
        });
        if let Some((handle, previous)) = existing {
            if previous == config {
                continue;
            }
            let joint = physics.world.impulse_joints.get_mut(handle, true).unwrap();
            let mut replacement = joint_data(&config);
            let same_frame = previous.kind == config.kind
                && previous.local_frame_a == config.local_frame_a
                && previous.local_frame_b == config.local_frame_b
                && previous.spring == config.spring
                && previous.enabled == config.enabled
                && previous.contacts_enabled == config.contacts_enabled;
            if same_frame {
                // Updating a live motor target is common gameplay input. Retain
                // compatible solver history, without carrying removed axes.
                for axis in 0..replacement.limits.len() {
                    if previous.limits == config.limits {
                        replacement.limits[axis].impulse = joint.data.limits[axis].impulse;
                    }
                    if previous.motor.is_some() && config.motor.is_some() {
                        replacement.motors[axis].impulse = joint.data.motors[axis].impulse;
                    }
                }
            } else {
                joint.impulses = Default::default();
            }
            joint.data = replacement;
            physics.joints.get_mut(&id).unwrap().config = config;
        } else {
            if let Some(previous) = physics.joints.remove(&id) {
                physics.world.impulse_joints.remove(previous.handle, true);
            }
            let handle = physics
                .world
                .impulse_joints
                .insert(a, b, joint_data(&config), true);
            physics.joints.insert(id, JointLink { handle, config });
        }
    }
    Ok(())
}

fn status(physics: &PhysicsState, link: &JointLink) -> Result<JointState2d, String> {
    let joint = physics
        .world
        .impulse_joints
        .get(link.handle)
        .ok_or("Missing joint handle for status")?;
    let a = physics
        .world
        .bodies
        .get(joint.body1())
        .ok_or("Missing joint body_a for status")?;
    let b = physics
        .world
        .bodies
        .get(joint.body2())
        .ok_or("Missing joint body_b for status")?;
    let frame_a = a.position() * joint.data.local_frame1;
    let frame_b = b.position() * joint.data.local_frame2;
    let delta = Vec2::from_array((frame_b.translation - frame_a.translation).to_array());
    let axis = Vec2::from_array((frame_a.rotation * Vector::X).to_array());
    let anchor_velocity = Vec2::from_array(
        (b.velocity_at_point(frame_b.translation) - a.velocity_at_point(frame_a.translation))
            .to_array(),
    );
    let (position, velocity, error) = match link.config.kind {
        JointKind2d::Revolute => (
            Some((frame_a.rotation.inverse() * frame_b.rotation).angle()),
            Some(b.angvel() - a.angvel()),
            delta.length(),
        ),
        JointKind2d::Prismatic => {
            let position = delta.dot(axis);
            let axis_velocity = Vec2::new(-axis.y, axis.x) * a.angvel();
            (
                Some(position),
                Some(anchor_velocity.dot(axis) + delta.dot(axis_velocity)),
                (delta - axis * position).length(),
            )
        }
        JointKind2d::Spring => {
            let distance = delta.length();
            // Coincident spring anchors have no radial direction; report zero
            // radial speed rather than a fabricated axis or nonfinite output.
            let velocity = if distance > 0. {
                anchor_velocity.dot(delta / distance)
            } else {
                0.
            };
            let rest = link
                .config
                .spring
                .as_ref()
                .ok_or("Missing spring settings")?
                .rest_length;
            (Some(distance), Some(velocity), (distance - rest).abs())
        }
        JointKind2d::Fixed => (None, None, delta.length()),
    };
    let state = JointState2d {
        position,
        velocity,
        anchor_error: error,
        enabled: joint.data.is_enabled(),
    };
    joints::validate_status(&state)?;
    Ok(state)
}

pub(crate) fn publish_status(world: &mut EngineWorld) -> Result<(), String> {
    let physics = world
        .resource::<PhysicsState>()
        .ok_or("Missing physics state")?;
    let states = physics
        .joints
        .iter()
        .map(|(id, link)| Ok((id.clone(), status(physics, link)?)))
        .collect::<Result<Vec<_>, String>>()?;
    for (id, state) in states {
        world.insert(&id, state)?;
    }
    Ok(())
}

pub(crate) fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    joints::validate_world(world)?;
    let physics = world
        .resource::<PhysicsState>()
        .ok_or("Missing physics state")?;
    for (id, link) in &physics.joints {
        if world.get::<PhysicsJoint2d>(id) != Some(&link.config) {
            return Err(format!(
                "Physics joint {id} components disagree with backend state; schedule existing joint edits/removals before physics2d.step"
            ));
        }
        if world.get::<JointState2d>(id) != Some(&status(physics, link)?) {
            return Err(format!(
                "Physics joint {id} observable state disagrees with backend state"
            ));
        }
    }
    for id in world.query::<PhysicsJoint2d>() {
        // A newly spawned joint after physics2d.step has not influenced the
        // solver yet. Its *absent* status and handle are a coherent pending
        // state, preserved by restore and initialized on the next step.
        if !physics.joints.contains_key(&id) && world.get::<JointState2d>(&id).is_some() {
            return Err(format!(
                "Pending physics joint {id} must not contain fabricated status"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../examples/support/mechanisms.rs"]
mod mechanisms;

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{Engine, InputState};

    use super::mechanisms;
    use mechanisms::{A as BODY_A, B as BODY_B, JOINT};

    fn engine() -> Engine {
        mechanisms::builder()
            .unwrap()
            .build(mechanisms::scene(JointKind2d::Revolute), 17)
            .unwrap()
    }

    fn resign(checkpoint: &mut engine_core::Checkpoint) {
        checkpoint.checksum = engine_core::canonical_hash(&(
            checkpoint.format,
            &checkpoint.engine,
            &checkpoint.catalog_hash,
            &checkpoint.scene_revision,
            checkpoint.tick,
            checkpoint.seed,
            &checkpoint.scene,
            &checkpoint.resources,
            &checkpoint.events,
        ))
        .unwrap();
    }

    #[test]
    fn restore_configuration_accepts_only_finite_solver_impulses_as_variable() {
        let config: PhysicsJoint2d = serde_json::from_value(serde_json::json!({
            "kind":"prismatic", "body_a":"91000000-0000-4000-8000-000000000001",
            "body_b":"91000000-0000-4000-8000-000000000002", "limits":[0,2],
            "motor":{"target_position":1,"target_velocity":0,"stiffness":50,"damping":5,"max_force":100}
        })).unwrap();
        let expected = joint_data(&config);
        let mut actual = expected;
        actual.limits[0].impulse = -12.;
        actual.motors[0].impulse = 5.;
        validate_data(&actual, &expected).unwrap();
        actual.motors[0].target_pos = 1.1;
        assert!(validate_data(&actual, &expected).is_err());
        actual = expected;
        actual.limits[0].impulse = f32::INFINITY;
        assert!(validate_data(&actual, &expected).is_err());
        actual = expected;
        actual.contacts_enabled = true;
        assert!(validate_data(&actual, &expected).is_err());
        actual = expected;
        actual.local_frame1.translation.x = 0.01;
        assert!(validate_data(&actual, &expected).is_err());
    }

    #[test]
    fn resigned_backend_joint_mutations_are_rejected_without_replacing_live_state() {
        let mutations: [fn(&mut PhysicsState); 10] = [
            |state| {
                state.joints.get_mut(JOINT).unwrap().handle = ImpulseJointHandle::invalid();
            },
            |state| {
                let handle = state.joints[JOINT].handle;
                state.world.impulse_joints.remove(handle, true);
            },
            |state| {
                let a = state.links[BODY_A].body;
                let b = state.links[BODY_B].body;
                state
                    .world
                    .impulse_joints
                    .insert(a, b, FixedJointBuilder::new(), true);
            },
            |state| {
                let a = state.links[BODY_A].body;
                let b = state.links[BODY_B].body;
                state
                    .world
                    .impulse_joints
                    .set_bodies(state.joints[JOINT].handle, b, a, true);
            },
            |state| {
                let handle = state.joints[JOINT].handle;
                state
                    .world
                    .impulse_joints
                    .get_mut(handle, true)
                    .unwrap()
                    .data
                    .local_frame1
                    .translation
                    .x += 0.1;
            },
            |state| {
                let handle = state.joints[JOINT].handle;
                state
                    .world
                    .impulse_joints
                    .get_mut(handle, true)
                    .unwrap()
                    .data
                    .motors[2]
                    .max_force += 1.;
            },
            |state| {
                let handle = state.joints[JOINT].handle;
                state
                    .world
                    .impulse_joints
                    .get_mut(handle, true)
                    .unwrap()
                    .data
                    .limits[2]
                    .impulse = f32::NAN;
            },
            |state| {
                let handle = state.joints[JOINT].handle;
                state
                    .world
                    .impulse_joints
                    .get_mut(handle, true)
                    .unwrap()
                    .impulses[0] = f32::INFINITY;
            },
            |state| {
                state.joints.insert(
                    "91000000-0000-4000-8000-000000000004".into(),
                    state.joints[JOINT].clone(),
                );
            },
            |state| {
                let a = state.links[BODY_A].body;
                let b = state.links[BODY_B].body;
                state
                    .world
                    .multibody_joints
                    .insert(a, b, FixedJointBuilder::new(), true)
                    .unwrap();
            },
        ];
        let mut engine = engine();
        engine.advance(12, InputState::default()).unwrap();
        let before = engine.snapshot().unwrap();
        let baseline = engine.checkpoint().unwrap();
        for (index, mutate) in mutations.into_iter().enumerate() {
            let mut checkpoint = baseline.clone();
            let mut state: PhysicsState =
                serde_json::from_value(checkpoint.resources[crate::PHYSICS2D_STATE].clone())
                    .unwrap();
            mutate(&mut state);
            checkpoint.resources.insert(
                crate::PHYSICS2D_STATE.into(),
                serde_json::to_value(state).unwrap(),
            );
            resign(&mut checkpoint);
            assert!(
                engine.restore(checkpoint).is_err(),
                "mutation {index} admitted"
            );
            assert_eq!(
                before,
                engine.snapshot().unwrap(),
                "mutation {index} replaced live state"
            );
        }
    }
}
