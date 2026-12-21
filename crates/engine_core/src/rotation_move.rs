//! Bounded collision-aware kinematic turns. Each retained segment describes the
//! center-of-mass path actually supplied to the solver, not just its endpoint.
use crate::{
    deferred_commands::EntityLifetime, kinematic_commands::KinematicPose, rotation_sweep::*,
};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

/// A full turn is divided into at most pi/16 radians per solver step. All turns
/// use the same schedule so simultaneous commands share one dimensional clock.
pub const MAX_ROTATION_MOVE_STEPS: usize = 32;
pub fn rotation_move_steps(angle: f32) -> usize {
    (libm::ceilf(angle.abs() / (std::f32::consts::PI / 16.)) as usize)
        .clamp(1, MAX_ROTATION_MOVE_STEPS)
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationMove {
    pub displacement: [f32; 3],
    pub pivot: [f32; 3],
    pub axis: [f32; 3],
    pub angle: f32,
    /// Global budgets across all segments and blockers, not per pair.
    pub max_pair_tests: u32,
    pub max_samples: u32,
}
impl RotationMove {
    pub fn path(&self, body: EntityLifetime, from: KinematicPose) -> RotatingBodyPath {
        RotatingBodyPath {
            body,
            from,
            displacement: self.displacement,
            pivot: self.pivot,
            axis: self.axis,
            angle: self.angle,
        }
    }
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        self.path(
            EntityLifetime {
                entity_id: String::new(),
                generation: 0,
            },
            KinematicPose {
                translation: [0.; 3],
                rotation: [0., 0., 0., 1.],
            },
        )
        .validate::<D>()?;
        if !(1..=MAX_ROTATION_PAIR_TESTS).contains(&self.max_pair_tests)
            || !(1..=MAX_ROTATION_SAMPLES).contains(&self.max_samples)
        {
            return Err("Rotation move requires global pair/sample budgets 1..65536".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationMoveSegment {
    pub path: RotatingBodyPath,
    /// Portion of this segment executed; the rest of the tick holds after a hit.
    pub fraction: f32,
}
impl RotationMoveSegment {
    pub fn end(&self) -> KinematicPose {
        self.path.pose_at(self.fraction)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationMoveResult {
    pub request: RotationMove,
    pub path: RotatingBodyPath,
    pub local_com: [f32; 3],
    /// Shared solver subdivision count, 1..32, selected before planning.
    pub steps: usize,
    pub segments: Vec<RotationMoveSegment>,
    /// Complete winning pair observation; its fraction is local to the final segment.
    pub hit: Option<RotationSweepResult>,
    pub pair_tests: u32,
    pub samples: u32,
}
/// Construct a segment whose COM follows a line and whose orientation takes the
/// requested signed short turn, matching a position-based solver target.
pub fn solver_segment(
    path: &RotatingBodyPath,
    local_com: [f32; 3],
    from: KinematicPose,
    index: usize,
    steps: usize,
) -> RotatingBodyPath {
    let desired = path.pose_at((index + 1) as f32 / steps as f32);
    let center = |p: &KinematicPose| {
        Vec3::from_array(p.translation)
            + Quat::from_array(p.rotation).normalize() * Vec3::from_array(local_com)
    };
    RotatingBodyPath {
        body: path.body.clone(),
        displacement: (center(&desired) - center(&from)).to_array(),
        from,
        pivot: local_com,
        axis: path.axis,
        angle: path.angle / steps as f32,
    }
}
/// Backend XY angle/quaternion conversion can round differently. Compare poses
/// geometrically while keeping all historical values intact in checkpoints.
pub fn same_pose(a: &KinematicPose, b: &KinematicPose) -> bool {
    let qa = Quat::from_array(a.rotation);
    let qb = Quat::from_array(b.rotation);
    a.translation
        .iter()
        .zip(b.translation)
        .all(|(a, b)| (a - b).abs() <= 0.0001)
        && qa.dot(qb).abs() >= 0.999999
}
impl RotationMoveResult {
    pub fn end(&self) -> KinematicPose {
        self.segments.last().expect("validated segments").end()
    }
    pub fn completed_fraction(&self) -> f32 {
        (self.segments.len() as f32 - 1.
            + self.segments.last().expect("validated segments").fraction)
            / self.steps as f32
    }
    pub fn completed_angle(&self) -> f32 {
        self.path.angle * self.completed_fraction()
    }
    pub fn remaining_angle(&self) -> f32 {
        self.path.angle - self.completed_angle()
    }
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        self.request.validate::<D>()?;
        self.path.validate::<D>()?;
        if self.path
            != self
                .request
                .path(self.path.body.clone(), self.path.from.clone())
            || self.segments.is_empty()
            || !(1..=MAX_ROTATION_MOVE_STEPS).contains(&self.steps)
            || self.steps < rotation_move_steps(self.path.angle)
            || self.segments.len() > self.steps
            || self.pair_tests > self.request.max_pair_tests
            || self.samples > self.request.max_samples
            || (self.pair_tests == 0 && self.samples != 0)
            || !Vec3::from_array(self.local_com).is_finite()
            || Vec3::from_array(self.local_com).length() > 1000.
            || (D == 2 && self.local_com[2] != 0.)
        {
            return Err("Invalid rotation move path, segments or budgets".into());
        }
        let mut from = self.path.from.clone();
        for (index, s) in self.segments.iter().enumerate() {
            s.path.validate::<D>()?;
            let expected = solver_segment(
                &self.path,
                self.local_com,
                s.path.from.clone(),
                index,
                self.steps,
            );
            if !same_pose(&from, &s.path.from)
                || s.path != expected
                || !s.fraction.is_finite()
                || !(0. ..=1.).contains(&s.fraction)
                || (index + 1 < self.segments.len() && s.fraction != 1.)
            {
                return Err("Invalid rotation move segment continuity".into());
            }
            from = s.end();
            from.validate::<D>()?;
        }
        if let Some(hit) = &self.hit {
            hit.validate::<D>()?;
            let last = self.segments.last().unwrap();
            if hit.request.initial_contact != InitialContact::AllowSeparation
                || hit.hit.as_ref().is_none_or(|h| h.fraction != last.fraction)
                || hit.request.a != last.path
                || hit.request.b.angle != 0.
                || hit.request.b.displacement != [0.; 3]
                || hit.request.b.pivot != [0.; 3]
                || hit.pair_tests > self.pair_tests
                || hit.samples > self.samples
                || hit.request.max_pair_tests > self.request.max_pair_tests
                || hit.request.max_samples > self.request.max_samples
            {
                return Err("Invalid rotation move hit".into());
            }
        } else if self.segments.len() != self.steps || self.segments.last().unwrap().fraction != 1.
        {
            return Err("Rotation move stopped without an observation".into());
        }
        Ok(())
    }
}

/// Shared multi-segment rotation move planner for both 2D and 3D physics adapters.
#[doc(hidden)]
pub fn plan_rotation_move<const D: u8>(
    path: RotatingBodyPath,
    request: &RotationMove,
    local_com: [f32; 3],
    steps: usize,
    blockers: &[(EntityLifetime, KinematicPose)],
    canonical: impl Fn(&KinematicPose) -> KinematicPose,
    mut sweep: impl FnMut(&RotationSweep) -> Result<RotationSweepResult, String>,
) -> Result<RotationMoveResult, String> {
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
        segment.validate::<D>()?;
        let mut winning: Option<RotationSweepResult> = None;
        // Stable UUID order, then convex child order. Every admitted blocker is
        // considered even after a zero-time hit; exhaustion never means success.
        for (body, blocker_from) in blockers {
            let remaining_pairs = request.max_pair_tests - result.pair_tests;
            let remaining_samples = request.max_samples - result.samples;
            if remaining_pairs == 0 || remaining_samples == 0 {
                return Err("Rotation move global work budget exhausted".into());
            }
            let blocker = RotatingBodyPath {
                body: body.clone(),
                from: blocker_from.clone(),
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
            let observation = sweep(&query)?;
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
    result.validate::<D>()?;
    Ok(result)
}
