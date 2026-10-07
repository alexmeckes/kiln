//! Reconcile engine-owned constraints with Rapier without throwing away warm
//! starts on unchanged ticks. Backend handles never enter authored components.
use crate::PhysicsState;
use crate::joints::{self, JointFrame, JointKind, JointState, MAX_PHYSICS_JOINTS, PhysicsJoint};
use engine_core::EngineWorld;
use glam::{Quat, Vec3};
use rapier3d::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JointLink {
    handle: ImpulseJointHandle,
    config: PhysicsJoint,
}

fn local_pose(frame: &JointFrame) -> Pose {
    // The authored quaternion has a small admission tolerance; normalize once
    // with pinned glam scalar/libm so the backend always gets a unit rotation.
    let q = Quat::from_array(frame.rotation).normalize().to_array();
    Pose::from_parts(
        Vector::from_array(frame.translation),
        Rotation::from_xyzw(q[0], q[1], q[2], q[3]),
    )
}
fn joint_data(config: &PhysicsJoint) -> GenericJoint {
    let axes = match config.kind {
        JointKind::Fixed => JointAxesMask::LOCKED_FIXED_AXES,
        JointKind::Revolute => JointAxesMask::LOCKED_REVOLUTE_AXES,
        JointKind::Prismatic => JointAxesMask::LOCKED_PRISMATIC_AXES,
        JointKind::Spherical => JointAxesMask::LOCKED_SPHERICAL_AXES,
    };
    let mut data = GenericJointBuilder::new(axes).build();
    data.set_local_frame1(local_pose(&config.local_frame_a));
    data.set_local_frame2(local_pose(&config.local_frame_b));
    data.set_enabled(config.enabled);
    data.set_contacts_enabled(config.contacts_enabled);
    let axis = match config.kind {
        JointKind::Revolute => Some(JointAxis::AngX),
        JointKind::Prismatic => Some(JointAxis::LinX),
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
    if physics.joints.len() > MAX_PHYSICS_JOINTS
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
        if !joint.impulses.iter().all(|v| v.is_finite()) {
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
        .query::<PhysicsJoint>()
        .into_iter()
        .map(|id| {
            let config = world.get::<PhysicsJoint>(&id).unwrap().clone();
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
                && previous.local_frame_b == config.local_frame_b;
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
                joint.impulses.fill(0.);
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

/// Canonical signed twist about local X using pinned glam scalar/libm math,
/// rather than the platform libm call in Rapier's convenience angle accessor.
fn signed_twist(rotation: Quat) -> f32 {
    let magnitude = rotation.x * rotation.x + rotation.w * rotation.w;
    if magnitude <= 1.0e-12 {
        // A pure 180-degree swing has no defined twist. This singular pose is
        // outside a satisfied hinge; choosing zero keeps diagnostics finite.
        return 0.;
    }
    let mut twist = Quat::from_xyzw(rotation.x, 0., 0., rotation.w).normalize();
    if twist.w < 0. || (twist.w == 0. && twist.x < 0.) {
        twist = -twist;
    }
    twist.to_scaled_axis().x
}

fn status(physics: &PhysicsState, link: &JointLink) -> Result<JointState, String> {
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
    let qa = Quat::from_array(frame_a.rotation.to_array());
    let qb = Quat::from_array(frame_b.rotation.to_array());
    let delta = Vec3::from_array((frame_b.translation - frame_a.translation).to_array());
    let axis = qa * Vec3::X;
    let (position, velocity, error) = match link.config.kind {
        JointKind::Revolute => {
            let angular = Vec3::from_array((b.angvel() - a.angvel()).to_array());
            (
                Some(signed_twist(qa.inverse() * qb)),
                Some(angular.dot(axis)),
                delta.length(),
            )
        }
        JointKind::Prismatic => {
            let position = delta.dot(axis);
            let anchor_velocity = Vec3::from_array(
                (b.velocity_at_point(frame_b.translation)
                    - a.velocity_at_point(frame_a.translation))
                .to_array(),
            );
            let axis_velocity = Vec3::from_array(a.angvel().to_array()).cross(axis);
            let velocity = anchor_velocity.dot(axis) + delta.dot(axis_velocity);
            (
                Some(position),
                Some(velocity),
                (delta - axis * position).length(),
            )
        }
        _ => (None, None, delta.length()),
    };
    let state = JointState {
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
        if world.get::<PhysicsJoint>(id) != Some(&link.config) {
            return Err(format!(
                "Physics joint {id} components disagree with backend state; schedule existing joint edits/removals before physics.step"
            ));
        }
        if world.get::<JointState>(id) != Some(&status(physics, link)?) {
            return Err(format!(
                "Physics joint {id} observable state disagrees with backend state"
            ));
        }
    }
    for id in world.query::<PhysicsJoint>() {
        // A newly spawned joint after physics.step has not influenced the
        // solver yet. Its *absent* status and handle are a coherent pending
        // state, preserved by restore and initialized on the next step.
        if !physics.joints.contains_key(&id) && world.get::<JointState>(&id).is_some() {
            return Err(format!(
                "Pending physics joint {id} must not contain fabricated status"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{Engine, EngineBuilder, InputState};
    use serde_json::json;

    const BODY_A: &str = "91000000-0000-4000-8000-000000000001";
    const BODY_B: &str = "91000000-0000-4000-8000-000000000002";
    const JOINT: &str = "91000000-0000-4000-8000-000000000003";

    fn engine() -> Engine {
        let mut scene = engine_model::Scene {
            schema_version: 1,
            id: "91000000-0000-4000-8000-000000000000".into(),
            label: "Joint backend integrity".into(),
            entities: BTreeMap::new(),
        };
        for (id, kind) in [(BODY_A, "fixed"), (BODY_B, "dynamic")] {
            scene.entities.insert(
                id.into(),
                engine_model::EntityDef {
                    label: kind.into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(engine_core::Transform::default()),
                        ),
                        (
                            crate::RIGID_BODY.into(),
                            json!(crate::RigidBody {
                                kind: kind.into(),
                                gravity_scale: 0.,
                                ..Default::default()
                            }),
                        ),
                        (
                            crate::COLLIDER.into(),
                            json!({"shape":"sphere","sensor":false}),
                        ),
                    ]),
                },
            );
        }
        scene.entities.insert(JOINT.into(), engine_model::EntityDef {
            label: "Joint".into(), parent: None,
            components: BTreeMap::from([(joints::PHYSICS_JOINT.into(), json!({
                "kind":"revolute", "body_a":BODY_A, "body_b":BODY_B,
                "limits":[-1,1], "motor":{"target_position":0.5,"target_velocity":0,"stiffness":20,"damping":4,"max_force":50}
            }))]),
        });
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::PhysicsPlugin).unwrap();
        builder.build(scene, 17).unwrap()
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
    fn principal_twist_is_signed_and_quaternion_sign_invariant() {
        for angle in [-3., -1., -0.02728, 0., 0.02728, 1., 3.] {
            let rotation = Quat::from_rotation_x(angle);
            let measured = signed_twist(rotation);
            assert!((measured - angle).abs() < 0.000001);
            assert_eq!(measured.to_bits(), signed_twist(-rotation).to_bits());
        }
        assert_eq!(signed_twist(Quat::from_xyzw(0., 1., 0., 0.)), 0.);
    }

    #[test]
    fn restore_configuration_accepts_only_finite_solver_impulses_as_variable() {
        let config: PhysicsJoint = serde_json::from_value(serde_json::json!({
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
                    .motors[3]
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
                    .limits[3]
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
                serde_json::from_value(checkpoint.resources[crate::PHYSICS_STATE].clone()).unwrap();
            mutate(&mut state);
            checkpoint.resources.insert(
                crate::PHYSICS_STATE.into(),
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
