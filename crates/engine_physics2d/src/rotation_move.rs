//! Plan against one reconciled snapshot before any command publishes movement.
use engine_core::{
    EngineWorld, Transform, kinematic_commands::KinematicPose, rotation_move::*, rotation_sweep::*,
};
use rapier2d::prelude::*;
pub(crate) fn canonical(p: &KinematicPose) -> KinematicPose {
    let p = backend(p);
    observed(&p)
}
pub(crate) fn backend(p: &KinematicPose) -> Pose {
    crate::geometry::pose(&Transform {
        translation: p.translation,
        rotation: p.rotation,
        ..Default::default()
    })
}
pub(crate) fn observed(p: &Pose) -> KinematicPose {
    KinematicPose {
        translation: [p.translation.x, p.translation.y, 0.],
        rotation: glam::Quat::from_rotation_z(p.rotation.angle()).to_array(),
    }
}
pub(crate) fn plan(
    world: &EngineWorld,
    path: RotatingBodyPath,
    request: &RotationMove,
    local_com: [f32; 3],
    steps: usize,
) -> Result<RotationMoveResult, String> {
    path.validate::<2>()?;
    let state = crate::motion_test::admitted_state(world, &path.body)?;
    let source = &state.links[&path.body.entity_id];
    let collider = &state.world.colliders[source.collider];
    if collider.is_sensor() {
        return Err("Rotation movement requires a solid collider".into());
    }
    crate::kinematic_sweep::source_parts(collider, Pose::IDENTITY)
        .map_err(|e| format!("Rotation source: {e:?}"))?;
    let mut result = RotationMoveResult {
        request: request.clone(),
        path: path.clone(),
        local_com,
        steps,
        segments: vec![],
        hit: None,
        pair_tests: 0,
        samples: 0,
    };
    let mut from = path.from.clone();
    for index in 0..steps {
        let segment = solver_segment(&path, local_com, from, index, steps);
        segment.validate::<2>()?;
        let mut winning: Option<RotationSweepResult> = None;
        // Stable UUID order, then convex child order. Every admitted blocker is
        // considered even after a zero-time hit; exhaustion never means success.
        for (id, link) in &state.links {
            if (source.platform.is_some() && link.character.is_some())
                || id == &path.body.entity_id
                || crate::relative_motion::pair_filter(state, &path.body.entity_id, id).is_some()
            {
                continue;
            }
            let remaining_pairs = request.max_pair_tests - result.pair_tests;
            let remaining_samples = request.max_samples - result.samples;
            if remaining_pairs == 0 || remaining_samples == 0 {
                return Err("Rotation move global work budget exhausted".into());
            }
            let blocker = RotatingBodyPath {
                body: world
                    .entity_lifetime(id)
                    .ok_or("Missing blocker lifetime")?,
                from: observed(state.world.bodies[link.body].position()),
                displacement: [0.; 3],
                pivot: [0.; 3],
                axis: path.axis,
                angle: 0.,
            };
            let query = RotationSweep {
                initial_contact: InitialContact::AllowSeparation,
                a: segment.clone(),
                b: blocker,
                max_pair_tests: remaining_pairs,
                max_samples: remaining_samples,
            };
            let observation = crate::test_rotation_sweep(world, &query)?;
            result.pair_tests += observation.pair_tests;
            result.samples += observation.samples;
            if let Some(hit) = &observation.hit
                && winning
                    .as_ref()
                    .is_none_or(|w| hit.fraction < w.hit.as_ref().unwrap().fraction)
            {
                winning = Some(observation);
            }
        }
        let fraction = winning
            .as_ref()
            .map_or(1., |w| w.hit.as_ref().unwrap().fraction);
        let sample = RotationMoveSegment {
            path: segment,
            fraction,
        };
        from = canonical(&sample.end());
        result.segments.push(sample);
        if winning.is_some() {
            result.hit = winning;
            break;
        }
    }
    result.validate::<2>()?;
    Ok(result)
}
