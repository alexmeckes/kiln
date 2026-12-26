//! Reconcile engine-owned constraints with Rapier without throwing away warm
//! starts on unchanged ticks. Backend handles never enter authored components.
use crate::PhysicsState;
use crate::joints::{self, JointFrame, JointKind, JointState, MAX_PHYSICS_JOINTS, PhysicsJoint};
use engine_core::EngineWorld;
use glam::{Quat, Vec3};
use rapier3d::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JointLink {
    generation: u64,
    handle: ImpulseJointHandle,
    config: PhysicsJoint,
    broken: bool,
    solver_impulse: [f32; 2],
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
        JointKind::Rope => JointAxesMask::empty(),
        JointKind::Spherical => JointAxesMask::LOCKED_SPHERICAL_AXES,
    };
    let mut data = GenericJointBuilder::new(axes).build();
    if let Some(rope) = &config.rope {
        data = RopeJoint::new(rope.max_length).into();
    }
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
        if !joint.impulses.iter().all(|v| v.is_finite())
            || !joint
                .peak_impulses
                .iter()
                .all(|v| v.is_finite() && *v >= 0.)
        {
            return Err("Physics checkpoint has a nonfinite joint impulse".into());
        }
        if link
            .solver_impulse
            .iter()
            .any(|v| !v.is_finite() || *v < 0.)
        {
            return Err("Nonfinite or negative joint impulse observation".into());
        }
        let mut expected = joint_data(&link.config);
        expected.set_enabled(link.config.enabled && !link.broken);
        expected.set_contacts_enabled(link.config.contacts_enabled || link.broken);
        validate_data(&joint.data, &expected)?;
    }
    Ok(())
}

/// Called after *all* bodies reconcile. Replacing a body removes its Rapier
/// joints automatically, so a surviving authored link must bind new handles.
/// Caller has already executed `joints::validate_world(world)?`.
pub(crate) fn reconcile_validated(world: &mut EngineWorld) -> Result<(), String> {
    let has_joints = world.has_component_type::<PhysicsJoint>();
    if !has_joints
        && world
            .resource::<PhysicsState>()
            .ok_or("Missing physics state")?
            .joints
            .is_empty()
    {
        return Ok(());
    }
    let (removed, updates) = {
        let physics = world
            .resource::<PhysicsState>()
            .ok_or("Missing physics state")?;
        let mut matched = 0usize;
        let mut updates: Vec<(String, PhysicsJoint, u64)> = Vec::new();
        if has_joints {
            for (view, config) in world.iter_views_with::<PhysicsJoint>() {
                let id = view.id();
                let handle = view.handle();
                let generation = view.generation();
                let a = world
                    .entity_handle(&config.body_a)
                    .and_then(|h| physics.links.get_by_handle_checked(h, &config.body_a))
                    .or_else(|| physics.links.get(&config.body_a))
                    .ok_or("Missing joint body_a after reconciliation")?
                    .body;
                let b = world
                    .entity_handle(&config.body_b)
                    .and_then(|h| physics.links.get_by_handle_checked(h, &config.body_b))
                    .or_else(|| physics.links.get(&config.body_b))
                    .ok_or("Missing joint body_b after reconciliation")?
                    .body;
                if let Some(link) = physics.joints.get_by_handle_checked(handle, id) {
                    matched += 1;
                    if link.generation == generation
                        && &link.config == config
                        && physics
                            .world
                            .impulse_joints
                            .get(link.handle)
                            .is_some_and(|joint| joint.body1() == a && joint.body2() == b)
                    {
                        continue;
                    }
                }
                updates.push((id.to_owned(), config.clone(), generation));
            }
        }
        let removed = if matched == physics.joints.len() {
            Vec::new()
        } else {
            physics
                .joints
                .keys()
                .filter(|id| world.get::<PhysicsJoint>(id).is_none())
                .cloned()
                .collect::<Vec<_>>()
        };
        (removed, updates)
    };
    if removed.is_empty() && updates.is_empty() {
        return Ok(());
    }
    let physics = world
        .resource_mut::<PhysicsState>()
        .ok_or("Missing physics state")?;
    physics.invalidate_live_validation();
    physics.contacts_synced_live = false;
    for id in removed {
        let link = physics.joints.remove(&id).unwrap();
        physics.world.impulse_joints.remove(link.handle, true);
    }
    for (id, config, generation) in updates {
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
        let existing = physics
            .joints
            .get(&id)
            .filter(|link| link.generation == generation)
            .and_then(|link| {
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
            replacement.set_enabled(config.enabled && !physics.joints[&id].broken);
            replacement.set_contacts_enabled(config.contacts_enabled || physics.joints[&id].broken);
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
            let retained = physics
                .joints
                .get(&id)
                .filter(|link| link.generation == generation)
                .map(|link| (link.broken, link.solver_impulse))
                .unwrap_or((false, [0.; 2]));
            if let Some(previous) = physics.joints.remove(&id) {
                physics.world.impulse_joints.remove(previous.handle, true);
            }
            let mut data = joint_data(&config);
            data.set_enabled(config.enabled && !retained.0);
            data.set_contacts_enabled(config.contacts_enabled || retained.0);
            let handle = physics.world.impulse_joints.insert(a, b, data, true);
            physics.joints.insert(
                id,
                JointLink {
                    generation,
                    handle,
                    config,
                    broken: retained.0,
                    solver_impulse: retained.1,
                },
            );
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
        JointKind::Rope => {
            let distance = delta.length();
            let velocity = Vector::from_array(
                (b.velocity_at_point(frame_b.translation)
                    - a.velocity_at_point(frame_a.translation))
                .to_array(),
            );
            let radial = if distance > 0. {
                velocity.dot(Vector::from_array(delta.to_array()) / distance)
            } else {
                0.
            };
            (
                Some(distance),
                Some(radial),
                (distance
                    - link
                        .config
                        .rope
                        .as_ref()
                        .ok_or("Missing rope settings")?
                        .max_length)
                    .max(0.),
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
        broken: link.broken,
        linear_impulse: link.solver_impulse[0],
        angular_impulse: link.solver_impulse[1],
    };
    joints::validate_status(&state)?;
    Ok(state)
}

// Rapier's final substep may have zero load after an earlier impact. The
// vendor observation retains peak absolute row impulses without solver feedback.
fn solver_impulse(joint: &ImpulseJoint) -> [f32; 2] {
    let mut sums = [0.; 2];
    for i in 0..6 {
        let impulse = joint.peak_impulses[i];
        sums[usize::from(i >= 3)] += impulse * impulse;
    }
    [sums[0].sqrt(), sums[1].sqrt()]
}

pub(crate) fn begin_step(physics: &mut PhysicsState) {
    for (_, joint) in physics.world.impulse_joints.iter_mut() {
        joint.peak_impulses = Default::default();
    }
}

/// Called only after a real solver tick; zero-delta reconciliation never breaks.
pub(crate) fn complete(world: &mut EngineWorld) -> Result<(), String> {
    if world
        .resource::<PhysicsState>()
        .ok_or("Missing physics state")?
        .joints
        .is_empty()
    {
        return Ok(());
    }
    let mut broken = Vec::new();
    let physics = world
        .resource_mut::<PhysicsState>()
        .ok_or("Missing physics state")?;
    for (id, link) in &mut physics.joints {
        if link.broken {
            continue;
        }
        let joint = physics
            .world
            .impulse_joints
            .get(link.handle)
            .ok_or("Missing joint backend")?;
        link.solver_impulse = if joint.data.is_enabled() {
            solver_impulse(joint)
        } else {
            [0.; 2]
        };
        if link.solver_impulse.iter().any(|v| !v.is_finite()) {
            return Err("Nonfinite joint solver load".into());
        }
        if let Some(limit) = &link.config.break_threshold
            && (link.solver_impulse[0] >= limit.linear_impulse
                || link.solver_impulse[1] >= limit.angular_impulse)
        {
            link.broken = true;
            let joint = physics
                .world
                .impulse_joints
                .get_mut(link.handle, false)
                .ok_or("Missing joint backend")?;
            joint.data.set_enabled(false);
            joint.data.set_contacts_enabled(true);
            broken.push((id.clone(), link.config.body_b.clone()));
        }
    }
    if !broken.is_empty() {
        physics.invalidate_live_validation();
        physics.contacts_synced_live = false;
    }
    for (id, body) in broken {
        world.emit(
            "physics.joint.broken",
            &id,
            Some(&body),
            "Joint exceeded solver impulse threshold",
        );
    }
    Ok(())
}

pub(crate) fn repair(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let config = world
        .get::<PhysicsJoint>(id)
        .ok_or("Repair requires a joint")?
        .clone();
    let physics = world
        .resource_mut::<PhysicsState>()
        .ok_or("Missing physics state")?;
    physics.invalidate_live_validation();
    physics.contacts_synced_live = false;
    let link = physics
        .joints
        .get_mut(id)
        .ok_or("Joint has not been admitted")?;
    if link.config != config {
        return Err("Repair requires reconciled authored settings".into());
    }
    let joint = physics
        .world
        .impulse_joints
        .get_mut(link.handle, true)
        .ok_or("Missing joint backend")?;
    joint.data = joint_data(&config);
    joint.impulses = Default::default();
    joint.peak_impulses = Default::default();
    link.broken = false;
    link.solver_impulse = [0.; 2];
    publish_status(world)
}

pub(crate) fn publish_status(world: &mut EngineWorld) -> Result<(), String> {
    let physics = world
        .resource::<PhysicsState>()
        .ok_or("Missing physics state")?;
    if physics.joints.is_empty() {
        return Ok(());
    }
    let mut states = Vec::new();
    for entry in physics.joints.entries() {
        let next = status(physics, &entry.value)?;
        let current = entry
            .handle
            .filter(|&h| world.entity_id(h) == Some(entry.id.as_str()))
            .map_or_else(
                || world.get::<JointState>(&entry.id),
                |h| world.get_by_handle::<JointState>(h),
            );
        if !current.is_some_and(|current| {
            engine_core::physics_joints::same_joint_state_bits(current, &next)
        }) {
            states.push((entry.id.clone(), next));
        }
    }
    engine_core::physics_joints::publish_joint_states::<3>(world, states)
}

pub(crate) fn validate_restored(world: &EngineWorld) -> Result<(), String> {
    joints::validate_world(world)?;
    let physics = world
        .resource::<PhysicsState>()
        .ok_or("Missing physics state")?;
    for (id, link) in &physics.joints {
        if world.entity_generation(id) != Some(link.generation)
            || world.get::<PhysicsJoint>(id) != Some(&link.config)
        {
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
    engine_core::physics_joints::validate_pending_joints::<PhysicsJoint, 3>(world, |id| {
        physics.joints.contains_key(id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{Engine, EngineBuilder, InputState};
    use serde_json::json;
    use std::collections::BTreeMap;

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
        let mutations: [fn(&mut PhysicsState); 11] = [
            |state| {
                let handle = state.joints[JOINT].handle;
                state
                    .world
                    .impulse_joints
                    .get_mut(handle, true)
                    .unwrap()
                    .peak_impulses[0] = f32::NAN;
            },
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
