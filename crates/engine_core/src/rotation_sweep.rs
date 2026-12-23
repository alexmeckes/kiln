//! Bounded read-only rigid paths. Rotation is explicit, never inferred from endpoints.
use crate::{
    EngineWorld,
    deferred_commands::EntityLifetime,
    kinematic_commands::{KinematicHit, KinematicPose},
    motion_test::MotionTest,
    relative_motion::RelativeMotionFilter,
};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
pub const ROTATION_SWEEP_TOLERANCE: f32 = 0.0001;
pub const MAX_ROTATION_PAIR_TESTS: u32 = 65536;
pub const MAX_ROTATION_SAMPLES: u32 = 65536;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotatingBodyPath {
    pub body: EntityLifetime,
    pub from: KinematicPose,
    /// World translation of the pivot over the normalized interval [0,1].
    pub displacement: [f32; 3],
    /// Body-local pivot in admitted meters, after scale; does not follow a target entity.
    pub pivot: [f32; 3],
    /// Fixed world unit axis. XY requires +Z or -Z, including for zero angle.
    pub axis: [f32; 3],
    /// Signed radians over [0,1], at most one full turn in either direction.
    pub angle: f32,
}
impl RotatingBodyPath {
    /// Sample a validated path at a fraction in [0,1], using portable scalar math.
    pub fn pose_at(&self, fraction: f32) -> KinematicPose {
        let start = Quat::from_array(self.from.rotation).normalize();
        if self.angle == 0. {
            return KinematicPose {
                translation: std::array::from_fn(|i| {
                    self.from.translation[i] + self.displacement[i] * fraction
                }),
                rotation: start.to_array(),
            };
        }
        let pivot = Vec3::from_array(self.pivot);
        let delta = Quat::from_axis_angle(
            Vec3::from_array(self.axis).normalize(),
            self.angle * fraction,
        );
        let rotation = (delta * start).normalize();
        let offset = start * pivot;
        let translation = Vec3::from_array(self.from.translation)
            + Vec3::from_array(self.displacement) * fraction
            + offset
            - delta * offset;
        KinematicPose {
            translation: translation.to_array(),
            rotation: rotation.to_array(),
        }
    }
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        MotionTest {
            from: self.from.clone(),
            displacement: self.displacement,
            margin: 0.,
        }
        .validate::<D>()?;
        let axis = Vec3::from_array(self.axis);
        let pivot = Vec3::from_array(self.pivot);
        if !axis.is_finite()
            || (axis.length_squared() - 1.).abs() > 0.0001
            || !pivot.is_finite()
            || pivot.length() > 1000.
            || !self.angle.is_finite()
            || self.angle.abs() > std::f32::consts::TAU
            || (D == 2 && (self.pivot[2] != 0. || self.axis[0] != 0. || self.axis[1] != 0.))
        {
            return Err("Rotation sweep requires unit world axis, pivot within 1000m, angle within +/-2pi and planar XY paths".into());
        }
        if self.angle != 0. {
            let center = Vec3::from_array(self.from.translation)
                + Quat::from_array(self.from.rotation).normalize() * pivot;
            let end = center + Vec3::from_array(self.displacement);
            // Conservative whole-orbit guard, not just the two endpoint origins.
            if (0..3).any(|i| {
                center[i].min(end[i]) - pivot.length() < -100000.
                    || center[i].max(end[i]) + pivot.length() > 100000.
            }) {
                return Err("Rotation sweep origin orbit exceeds world bounds".into());
            }
        }
        Ok(())
    }
}
/// Raw queries retain conservative stop-on-touch unless explicitly requested.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitialContact {
    #[default]
    Stop,
    /// Advance only across an interval certified by a separating support plane.
    AllowSeparation,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationSweep {
    #[serde(default)]
    pub initial_contact: InitialContact,
    pub a: RotatingBodyPath,
    pub b: RotatingBodyPath,
    pub max_pair_tests: u32,
    /// Contact queries plus support-point extrema across all pairs, not per child.
    pub max_samples: u32,
}
impl RotationSweep {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        self.a.validate::<D>()?;
        self.b.validate::<D>()?;
        if self.a.body.entity_id == self.b.body.entity_id
            || !(1..=MAX_ROTATION_PAIR_TESTS).contains(&self.max_pair_tests)
            || !(1..=MAX_ROTATION_SAMPLES).contains(&self.max_samples)
        {
            return Err(
                "Rotation sweep requires distinct bodies and pair/sample budgets 1..65536".into(),
            );
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationSweepHit {
    pub fraction: f32,
    pub pose_a: KinematicPose,
    pub pose_b: KinematicPose,
    pub point_a: [f32; 3],
    pub point_b: [f32; 3],
    pub normal_a: [f32; 3],
    pub normal_b: [f32; 3],
    pub part_a: u32,
    pub part_b: u32,
    /// Signed separation; a positive value <= tolerance is a conservative candidate.
    pub separation: f32,
    pub penetrating: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationSweepResult {
    pub request: RotationSweep,
    pub filtered: Option<RelativeMotionFilter>,
    pub hit: Option<RotationSweepHit>,
    pub pair_tests: u32,
    pub samples: u32,
}
impl RotationSweepResult {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        self.request.validate::<D>()?;
        if self.pair_tests > self.request.max_pair_tests
            || self.samples > self.request.max_samples
            || (self.pair_tests == 0 && self.samples != 0)
            || (self.filtered.is_some()
                && (self.hit.is_some() || self.pair_tests != 0 || self.samples != 0))
        {
            return Err("Invalid rotation sweep work or filter result".into());
        }
        if let Some(h) = &self.hit {
            if self.samples == 0
                || h.part_a >= self.pair_tests
                || h.part_b >= self.pair_tests
                || h.pose_a != self.request.a.pose_at(h.fraction)
                || h.pose_b != self.request.b.pose_at(h.fraction)
                || !h.separation.is_finite()
                || h.separation.abs() > 1e9
                || h.separation > ROTATION_SWEEP_TOLERANCE
                || (h.fraction != 0. && h.separation < -ROTATION_SWEEP_TOLERANCE)
                || h.penetrating != (h.fraction == 0. && h.separation < 0.)
            {
                return Err("Invalid rotation sweep impact observation".into());
            }
            h.pose_a.validate::<D>()?;
            h.pose_b.validate::<D>()?;
            for (body, point, normal) in [
                (&self.request.a.body, h.point_a, h.normal_a),
                (&self.request.b.body, h.point_b, h.normal_b),
            ] {
                KinematicHit {
                    collider: body.clone(),
                    fraction: h.fraction,
                    point,
                    normal,
                    started_overlapping: h.penetrating,
                }
                .validate::<D>()?;
            }
        }
        Ok(())
    }
    /// Check provenance without resampling or requiring old bodies to remain live.
    pub fn validate_history<const D: u8>(&self, w: &EngineWorld) -> Result<(), String> {
        self.validate::<D>()?;
        w.validate_entity_lifetime_history(&self.request.a.body)?;
        w.validate_entity_lifetime_history(&self.request.b.body)
    }
}

/// Dimension-neutral closest contact sample returned by a physics backend.
#[doc(hidden)]
pub struct ContactSample {
    pub dist: f32,
    pub point_a: [f32; 3],
    pub point_b: [f32; 3],
    pub normal_a: [f32; 3],
    pub normal_b: [f32; 3],
}

/// Shared conservative advancement driver over convex child pairs for 2D and 3D adapters.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn resolve_rotation_sweep<const D: u8>(
    request: &RotationSweep,
    a_radii: &[f32],
    b_radii: &[f32],
    mut bounds_intersect: impl FnMut(usize, usize) -> bool,
    mut sample_contact: impl FnMut(
        usize,
        usize,
        &KinematicPose,
        &KinematicPose,
        f32,
    ) -> Result<Option<ContactSample>, String>,
    mut sample_support: impl FnMut(
        usize,
        usize,
        f32,
        glam::DVec3,
        glam::DVec3,
        f64,
    ) -> (
        Option<crate::contact_separation::SupportMotion>,
        Option<crate::contact_separation::SupportMotion>,
    ),
) -> Result<RotationSweepResult, String> {
    let mut result = RotationSweepResult {
        request: request.clone(),
        filtered: None,
        hit: None,
        pair_tests: 0,
        samples: 0,
    };
    let relative_speed = if D == 2 {
        (glam::Vec2::new(request.b.displacement[0], request.b.displacement[1])
            - glam::Vec2::new(request.a.displacement[0], request.a.displacement[1]))
        .length()
    } else {
        (Vec3::from_array(request.b.displacement) - Vec3::from_array(request.a.displacement))
            .length()
    };
    for (ia, &ra) in a_radii.iter().enumerate() {
        for (ib, &rb) in b_radii.iter().enumerate() {
            if result.pair_tests == request.max_pair_tests {
                return Err("Rotation sweep pair-test budget exceeded".into());
            }
            result.pair_tests += 1;
            if !bounds_intersect(ia, ib) {
                continue;
            }
            // Every shape point moves no faster than pivot translation plus angular
            // travel times its maximum pivot radius. This bounds distance reduction
            // over the WHOLE curved interval, including full turns with identical ends.
            let speed = (relative_speed + request.a.angle.abs() * ra + request.b.angle.abs() * rb)
                * 1.00001;
            if !speed.is_finite() {
                return Err("Rotation sweep speed bound is nonfinite".into());
            }
            let mut fraction = 0.;
            loop {
                if result.samples == request.max_samples {
                    return Err("Rotation sweep sample budget exceeded".into());
                }
                result.samples += 1;
                let pose_a = request.a.pose_at(fraction);
                let pose_b = request.b.pose_at(fraction);
                let closure = speed * (1. - fraction);
                // None proves the remaining bounded motion cannot close the gap.
                let Some(h) =
                    sample_contact(ia, ib, &pose_a, &pose_b, closure + ROTATION_SWEEP_TOLERANCE)?
                else {
                    break;
                };
                if !h.dist.is_finite() {
                    return Err("Rotation sweep distance is nonfinite".into());
                }
                if fraction != 0. && h.dist < -ROTATION_SWEEP_TOLERANCE {
                    return Err("Rotation sweep lost conservative numerical progress".into());
                }
                if h.dist <= ROTATION_SWEEP_TOLERANCE {
                    if h.dist >= 0.
                        && request.initial_contact == InitialContact::AllowSeparation
                        && fraction < 1.
                        && (request.a.displacement != [0.; 3]
                            || request.b.displacement != [0.; 3]
                            || request.a.angle != 0.
                            || request.b.angle != 0.)
                    {
                        let normal = glam::DVec3::from_array(h.normal_a.map(f64::from)).normalize();
                        let origin = (Vec3::from_array(pose_a.translation)
                            + Quat::from_array(pose_a.rotation).normalize()
                                * Vec3::from_array(request.a.pivot))
                        .as_dvec3();
                        let plane_speed = normal.dot(
                            (Vec3::from_array(request.a.displacement).as_dvec3()
                                + Vec3::from_array(request.b.displacement).as_dvec3())
                                * 0.5,
                        );
                        if let (Some(sa), Some(sb)) =
                            sample_support(ia, ib, fraction, normal, origin, plane_speed)
                            && let Some(span) = crate::contact_separation::certified_prefix(
                                &sa,
                                &sb,
                                1. - fraction,
                                [
                                    normal.dot(Vec3::from_array(request.b.displacement).as_dvec3())
                                        - plane_speed,
                                    0.,
                                    normal.dot(Vec3::from_array(request.a.displacement).as_dvec3())
                                        - plane_speed,
                                ],
                                &mut result.samples,
                                request.max_samples,
                            )?
                        {
                            let mut next = (fraction + span).min(1.);
                            if next - fraction > span {
                                next = next.next_down();
                            }
                            if next == 1. {
                                break;
                            }
                            if next > fraction {
                                fraction = next;
                                continue;
                            }
                        }
                    }
                    let hit = RotationSweepHit {
                        fraction,
                        pose_a,
                        pose_b,
                        point_a: h.point_a,
                        point_b: h.point_b,
                        normal_a: h.normal_a,
                        normal_b: h.normal_b,
                        part_a: ia as u32,
                        part_b: ib as u32,
                        separation: h.dist,
                        penetrating: fraction == 0. && h.dist < 0.,
                    };
                    if result
                        .hit
                        .as_ref()
                        .is_none_or(|old| fraction < old.fraction)
                    {
                        result.hit = Some(hit);
                    }
                    break;
                }
                if speed == 0. || fraction == 1. || h.dist > closure + ROTATION_SWEEP_TOLERANCE {
                    break;
                }
                // Keep a safety fraction of the provably contact-free interval. Never
                // jump a fixed angular subdivision or infer clearance from endpoints.
                let next = (fraction + 0.9 * h.dist / speed).min(1.);
                if !next.is_finite() || next <= fraction {
                    return Err("Rotation sweep numerical progress stalled".into());
                }
                fraction = next;
            }
        }
    }
    result.validate::<D>()?;
    Ok(result)
}
