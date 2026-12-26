//! Ordinary kinematic commands use position targets only during their accepted
//! step. Restore the legacy dimensional body type and hold with zero velocity.
use engine_core::kinematic_commands::*;
use engine_core::{EngineWorld, Transform, deferred_commands::EntityLifetime};
use rapier3d::prelude::*;
use std::collections::BTreeMap;
pub(crate) fn eligible(world: &EngineWorld, id: &str) -> bool {
    world
        .get::<crate::RigidBody>(id)
        .is_some_and(|b| b.kind == "kinematic")
        && world.get::<crate::CharacterController>(id).is_none()
        && world.get::<crate::CharacterPlatform>(id).is_none()
}
pub fn queue_kinematic_command(
    world: &mut EngineWorld,
    target: &EntityLifetime,
    command: KinematicCommand,
) -> Result<KinematicCommandId, String> {
    if !command_eligible(world, &target.entity_id, &command) {
        return Err("Kinematic command requires matching ordinary-body or explicit platform authority; controllers remain exclusive".into());
    }
    if let KinematicCommand::MovePlatform { request, .. } = &command
        && request.axis != [0., 1., 0.]
        && !crate::platform_motion::tilting(world, &target.entity_id)
    {
        return Err(
            "Upright platform motion requires the +Y axis; other axes require tilting:true".into(),
        );
    }
    enqueue::<3>(world, target, command)
}
pub fn queue_platform_move(
    world: &mut EngineWorld,
    target: &EntityLifetime,
    request: engine_core::rotation_move::RotationMove,
) -> Result<KinematicCommandId, String> {
    queue_platform_move_with(world, target, request, PlatformObstacles::All)
}
/// Queue a platform move and choose which solids may stop it.
pub fn queue_platform_move_with(
    world: &mut EngineWorld,
    target: &EntityLifetime,
    request: engine_core::rotation_move::RotationMove,
    obstacles: PlatformObstacles,
) -> Result<KinematicCommandId, String> {
    queue_kinematic_command(
        world,
        target,
        KinematicCommand::MovePlatform { request, obstacles },
    )
}
fn command_eligible(world: &EngineWorld, id: &str, command: &KinematicCommand) -> bool {
    if matches!(command, KinematicCommand::MovePlatform { .. }) {
        crate::platform_motion::eligible(world, id)
    } else if matches!(command, KinematicCommand::Recover { .. }) {
        eligible(world, id) || crate::platform_motion::eligible(world, id)
    } else {
        eligible(world, id)
    }
}
struct StepBody {
    record: usize,
    original_type: RigidBodyType,
    sweep: Option<KinematicSweep>,
    slide: Option<engine_core::slide_test::SlideTestResult>,
    rotation: Option<engine_core::rotation_move::RotationMoveResult>,
    platform: bool,
}
pub(crate) struct StepCommands {
    pub controls: KinematicCommands<3>,
    bodies: BTreeMap<String, StepBody>,
    pub batches: crate::kinematic_batches::BatchStep,
}
pub(crate) fn apply(world: &mut EngineWorld, dt: f32) -> Result<Option<StepCommands>, String> {
    let controls = world
        .resource::<KinematicCommands<3>>()
        .ok_or("Missing kinematic commands")?;
    validate(controls)?;
    if dt <= 0.
        || (controls.records.iter().all(|r| r.outcome.is_some())
            && world
                .resource::<engine_core::kinematic_batches::KinematicBatches<3>>()
                .is_none_or(|q| q.records.iter().all(|r| r.outcome.is_some())))
    {
        return Ok(None);
    }
    let state = world
        .resource::<crate::PhysicsState>()
        .ok_or("Missing physics solver")?;
    // One bounded schedule for this dimension. Failed or superseded eligible
    // requests may conservatively increase the count, but cannot decrease safety.
    let rotation_steps = pending_rotation_steps(
        world,
        controls,
        eligible,
        crate::kinematic_batches::steps(world),
    );
    let mut plan = StepCommands {
        controls: controls.clone(),
        bodies: BTreeMap::new(),
        batches: crate::kinematic_batches::prepare(world, dt, rotation_steps)?,
    };
    let mut staged = BTreeMap::new();
    for i in 0..plan.controls.records.len() {
        let r = &mut plan.controls.records[i];
        if r.outcome.is_some() {
            continue;
        }
        let id = &r.target.entity_id;
        if world.entity_lifetime(id).as_ref() != Some(&r.target) {
            r.outcome = Some(KinematicOutcome::TargetExpired);
            continue;
        }
        if !command_eligible(world, id, &r.command) || !state.links.contains_key(id) {
            r.outcome = Some(KinematicOutcome::UnsupportedBody);
            continue;
        }
        if !world.is_entity_active(id) {
            continue;
        }
        let link = &state.links[id];
        let mut body = state.world.bodies[link.body].clone();
        let original_type = body.body_type();
        let mut next = match &r.command {
            KinematicCommand::MoveTo { pose } | KinematicCommand::Teleport { pose } => {
                crate::pose(&Transform {
                    translation: pose.translation,
                    rotation: pose.rotation,
                    ..Default::default()
                })
            }
            KinematicCommand::MoveAndRotate { .. }
            | KinematicCommand::MovePlatform { .. }
            | KinematicCommand::Recover { .. } => *body.position(),
            KinematicCommand::MoveAndCollide { displacement, .. }
            | KinematicCommand::MoveAndSlide { displacement, .. } => {
                let mut next = *body.position();
                next.translation += Vector::from_array(*displacement);
                next
            }
        };
        if !next.translation.is_finite() || next.translation.abs().max_element() > 100000. {
            r.outcome = Some(KinematicOutcome::PoseOutOfRange);
            continue;
        }
        let teleport = matches!(
            r.command,
            KinematicCommand::Teleport { .. } | KinematicCommand::Recover { .. }
        );
        let check_endpoint = |body: &mut rapier3d::prelude::RigidBody,
                              next: Pose,
                              step_dt: f32|
         -> Result<(), KinematicOutcome> {
            let mut target_transform = link.last_transform.clone();
            target_transform.translation = next.translation.to_array();
            target_transform.rotation = next.rotation.to_array();
            let local = crate::physical_local_transform(
                &target_transform,
                link.parent_matrix.as_deref().copied(),
            );
            if !local
                .translation
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 100000.)
            {
                return Err(KinematicOutcome::PoseOutOfRange);
            }
            if !teleport {
                body.recompute_mass_properties_from_colliders(&state.world.colliders);
                let v = RigidBodyPosition {
                    position: *body.position(),
                    next_position: next,
                }
                .interpolate_velocity(1. / step_dt, body.mass_properties().local_mprops.local_com);
                if (engine_core::body_controls::BodyCommand::SetVelocity {
                    linear: v.linvel.to_array(),
                    angular: v.angvel.to_array(),
                })
                .validate::<3>()
                .is_err()
                {
                    return Err(KinematicOutcome::VelocityOutOfRange);
                }
            }
            Ok(())
        };
        if let Err(outcome) = check_endpoint(&mut body, next, dt) {
            r.outcome = Some(outcome);
            continue;
        }
        if let KinematicCommand::Recover {
            clearance,
            max_distance,
            max_iterations,
        } = &r.command
        {
            let request = engine_core::recovery_test::RecoveryTest {
                from: crate::rotation_move::observed(body.position()),
                clearance: *clearance,
                max_distance: *max_distance,
                max_iterations: *max_iterations,
            };
            let result = match crate::test_recovery(world, &r.target, &request) {
                Ok(result) => result,
                Err(_) => {
                    r.outcome = Some(KinematicOutcome::QueryFailed);
                    continue;
                }
            };
            if result.unresolved {
                r.recovery = Some(result);
                r.outcome = Some(KinematicOutcome::RecoveryUnresolved);
                continue;
            }
            next.translation = Vector::from_array(result.end.translation);
            if let Err(outcome) = check_endpoint(&mut body, next, dt) {
                r.outcome = Some(outcome);
                continue;
            }
            r.recovery = Some(result);
        }
        let mut sweep = None;
        if let KinematicCommand::MoveAndCollide {
            displacement,
            margin,
        } = &r.command
        {
            let delta = Vector::from_array(*displacement);
            let (resolved, hit) = match crate::kinematic_sweep::resolve(
                state,
                id,
                *body.position(),
                delta,
                *margin,
            ) {
                Ok(result) => result,
                Err(outcome) => {
                    r.outcome = Some(outcome);
                    continue;
                }
            };
            next = resolved;
            sweep = Some(KinematicSweep {
                start: body.translation().to_array(),
                travel: [0.; 3],
                remainder: *displacement,
                hit,
            });
        }
        let mut slide = None;
        if let KinematicCommand::MoveAndSlide {
            displacement,
            margin,
            max_slides,
        } = &r.command
        {
            if let Err(outcome) = crate::kinematic_sweep::source_parts(
                &state.world.colliders[link.collider],
                *body.position(),
            ) {
                r.outcome = Some(outcome);
                continue;
            }
            let request = engine_core::slide_test::SlideTest {
                from: KinematicPose {
                    translation: body.translation().to_array(),
                    rotation: body.rotation().to_array(),
                },
                displacement: *displacement,
                margin: *margin,
                max_slides: *max_slides,
            };
            let result = match crate::test_slide(world, &r.target, &request) {
                Ok(result) => result,
                Err(_) => {
                    r.outcome = Some(KinematicOutcome::QueryFailed);
                    continue;
                }
            };
            // Preserve the backend orientation exactly; a quaternion/angle roundtrip
            // could otherwise introduce angular motion in a translation-only command.
            next = *body.position();
            next.translation = Vector::from_array(result.end.translation);
            slide = Some(result);
        }
        if slide.is_some() {
            // Sliding can redirect travel into another axis; recheck local-frame
            // and velocity limits on the resolved endpoint before publication.
            if let Err(outcome) = check_endpoint(&mut body, next, dt) {
                r.outcome = Some(outcome);
                continue;
            }
        }
        let platform = matches!(r.command, KinematicCommand::MovePlatform { .. });
        let mut rotation = None;
        if let KinematicCommand::MoveAndRotate { request }
        | KinematicCommand::MovePlatform { request, .. } = &r.command
        {
            body.recompute_mass_properties_from_colliders(&state.world.colliders);
            let com = body.mass_properties().local_mprops.local_com;
            if platform
                && let Err(outcome) = crate::platform_motion::admit(
                    world,
                    id,
                    &body,
                    &state.world.colliders,
                    request,
                    dt,
                )
            {
                r.outcome = Some(outcome);
                continue;
            }
            let steps = if platform { 1 } else { rotation_steps };
            let obstacles = match &r.command {
                KinematicCommand::MovePlatform { obstacles, .. } => *obstacles,
                _ => PlatformObstacles::All,
            };
            let path = request.path(
                r.target.clone(),
                crate::rotation_move::observed(body.position()),
            );
            let result = match crate::rotation_move::plan(
                world,
                path,
                request,
                com.to_array(),
                steps,
                obstacles,
            ) {
                Ok(result) => result,
                Err(_) => {
                    r.outcome = Some(KinematicOutcome::QueryFailed);
                    continue;
                }
            };
            // Check every actual short solver path before publishing any body.
            let mut probe = body.clone();
            let mut failure = None;
            for segment in &result.segments {
                let end = crate::rotation_move::backend(&segment.end());
                if let Err(outcome) = check_endpoint(&mut probe, end, dt / steps as f32) {
                    failure = Some(outcome);
                    break;
                }
                probe.set_position(end, true);
            }
            if let Some(outcome) = failure {
                r.outcome = Some(outcome);
                continue;
            }
            next = crate::rotation_move::backend(&result.end());
            rotation = Some(result);
        }
        body.set_body_type(RigidBodyType::KinematicPositionBased, true);
        body.set_linvel(Vector::ZERO, true);
        body.set_angvel(Vector::ZERO, true);
        if teleport {
            body.set_position(next, true);
        }
        body.set_next_kinematic_position(next);
        if platform {
            crate::platform_motion::set_resolved_velocity(&mut body, next, dt);
        }
        let id = id.clone();
        staged.insert(id.clone(), body);
        if let Some(previous) = plan.bodies.insert(
            id,
            StepBody {
                record: i,
                original_type,
                sweep,
                slide,
                rotation,
                platform,
            },
        ) {
            plan.controls.records[previous.record].outcome = Some(KinematicOutcome::Superseded);
        }
    }
    let state = world.resource_mut::<crate::PhysicsState>().unwrap();
    plan.batches.publish(state);
    for (id, body) in staged {
        let handle = state.links[&id].body;
        *state.world.bodies.get_mut(handle).unwrap() = body;
        state.mark_body_dirty(handle);
    }
    Ok(Some(plan))
}
/// Capture solved motion before clearing the one-step velocity. This runs inside
/// the solver boundary, before component publication or any checkpoint can occur.
pub(crate) fn finish(state: &mut crate::PhysicsState, plan: &mut Option<StepCommands>) {
    let Some(plan) = plan else { return };
    plan.batches.finish(state);
    for (id, applied) in &mut plan.bodies {
        let handle = state.links[id].body;
        let body = &mut state.world.bodies[handle];
        let end = KinematicPose {
            translation: body.translation().to_array(),
            rotation: body.rotation().to_array(),
        };
        let linear = body.linvel().to_array();
        let angular = body.angvel().to_array();
        finish_record(
            &mut plan.controls.records[applied.record],
            end,
            linear,
            angular,
            applied.sweep.take(),
            applied.slide.take(),
            applied.rotation.take(),
        );
        body.set_body_type(applied.original_type, true);
        body.set_linvel(Vector::ZERO, true);
        body.set_angvel(Vector::ZERO, true);
        state.mark_body_dirty(handle);
    }
}

/// Lightweight `EventHandler` that records collider pairs whose contact or
/// sensor intersection state transitioned during `step_solver`.
pub(crate) struct StepEventCollector3d {
    contact_pairs: std::sync::Mutex<Vec<(ColliderHandle, ColliderHandle)>>,
    sensor_pairs: std::sync::Mutex<Vec<(ColliderHandle, ColliderHandle)>>,
}

pub(crate) type ColliderHandlePairs = Vec<(ColliderHandle, ColliderHandle)>;

impl StepEventCollector3d {
    pub(crate) fn new(
        contact_pairs: ColliderHandlePairs,
        sensor_pairs: ColliderHandlePairs,
    ) -> Self {
        Self {
            contact_pairs: std::sync::Mutex::new(contact_pairs),
            sensor_pairs: std::sync::Mutex::new(sensor_pairs),
        }
    }

    pub(crate) fn into_inner(self) -> (ColliderHandlePairs, ColliderHandlePairs) {
        (
            self.contact_pairs.into_inner().unwrap_or_default(),
            self.sensor_pairs.into_inner().unwrap_or_default(),
        )
    }
}

impl EventHandler for StepEventCollector3d {
    fn handle_collision_event(
        &self,
        _bodies: &RigidBodySet,
        _colliders: &ColliderSet,
        event: CollisionEvent,
        _contact_pair: Option<&ContactPair>,
    ) {
        let pair = (event.collider1(), event.collider2());
        if event.sensor() {
            if let Ok(mut list) = self.sensor_pairs.lock() {
                list.push(pair);
            }
        } else if let Ok(mut list) = self.contact_pairs.lock() {
            list.push(pair);
        }
    }

    fn handle_contact_force_event(
        &self,
        _dt: Real,
        _bodies: &RigidBodySet,
        _colliders: &ColliderSet,
        _contact_pair: &ContactPair,
        _total_force_magnitude: Real,
    ) {
    }

    fn handle_soft_body_tear_event(&self, _soft_bodies: &SoftBodySet, _event: &SoftBodyTearEvent) {}
}

/// A turn subdivides this dimensional solver tick. Preserve every other
/// position-based body's original COM trajectory; do not make it reach its target
/// on the first subdivision. Game callbacks and tick-end events still run once.
pub(crate) fn step_solver(
    state: &mut crate::PhysicsState,
    plan: &Option<StepCommands>,
    dt: f32,
    events: &StepEventCollector3d,
) {
    crate::parallel::ensure_rapier_thread_pool(&mut state.world);
    let rotating = plan.as_ref().is_some_and(|p| {
        p.batches.active()
            || p.bodies
                .values()
                .any(|b| !b.platform && b.rotation.is_some())
    });
    let filter = crate::collision_exceptions::PairFilter::new(state);
    if !rotating {
        state.world.step_with_events(&filter, events);
        return;
    }
    let steps = plan
        .as_ref()
        .unwrap()
        .bodies
        .values()
        .filter(|b| !b.platform)
        .find_map(|b| b.rotation.as_ref().map(|r| r.steps))
        .unwrap_or_else(|| plan.as_ref().unwrap().batches.steps);
    let targets: Vec<_> = state
        .world
        .bodies
        .iter()
        .filter(|(_, b)| b.body_type() == RigidBodyType::KinematicPositionBased)
        .map(|(h, b)| {
            let start = *b.position();
            let end = *b.next_position();
            let com = b.mass_properties().local_mprops.local_com;
            let velocity = RigidBodyPosition {
                position: start,
                next_position: end,
            }
            .interpolate_velocity(1., com);
            (h, start, end, com, velocity)
        })
        .collect();
    state.world.integration_parameters.dt = dt / steps as f32;
    for index in 0..steps {
        let fraction = (index + 1) as f32 / steps as f32;
        for (handle, start, end, com, velocity) in &targets {
            let pose = if index + 1 == steps {
                *end
            } else {
                velocity.integrate(fraction, start, com)
            };
            state.world.bodies[*handle].set_next_kinematic_position(pose);
        }
        if let Some(plan) = plan {
            plan.batches.target_slice(state, index);
            for (id, b) in &plan.bodies {
                if !b.platform
                    && let Some(rotation) = &b.rotation
                {
                    let segment = &rotation.segments[index.min(rotation.segments.len() - 1)];
                    state.world.bodies[state.links[id].body]
                        .set_next_kinematic_position(crate::rotation_move::backend(&segment.end()));
                }
            }
        }
        state.world.step_with_events(&filter, events);
    }
    // The saved integration contract remains the fixed tick, not its last slice.
    state.world.integration_parameters.dt = dt;
}
