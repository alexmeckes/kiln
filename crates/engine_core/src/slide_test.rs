//! Bounded sweep-and-slide planning over an immutable admitted geometry sample.
use crate::{
    deferred_commands::EntityLifetime,
    kinematic_commands::KinematicPose,
    motion_test::{MotionTest, MotionTestResult},
};
use glam::Vec3;
use serde::{Deserialize, Serialize};

pub const MAX_SLIDE_SEGMENTS: u8 = 16;
pub const SLIDE_TOLERANCE: f32 = 0.00001;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlideTest {
    pub from: KinematicPose,
    pub displacement: [f32; 3],
    /// Per-segment backoff along travel, not geometric inflation or recovery.
    pub margin: f32,
    /// Maximum sweep samples, including the final unobstructed segment.
    pub max_slides: u8,
}
impl SlideTest {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        self.motion(self.from.clone(), self.displacement)
            .validate::<D>()?;
        if !(1..=MAX_SLIDE_SEGMENTS).contains(&self.max_slides) {
            return Err("Slide requires 1..16 sweep samples".into());
        }
        Ok(())
    }
    fn motion(&self, from: KinematicPose, displacement: [f32; 3]) -> MotionTest {
        MotionTest {
            from,
            displacement,
            margin: self.margin,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlideStatus {
    Complete,
    Blocked,
    InitialOverlap,
    IterationLimit,
    Stalled,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlideSegment {
    pub motion: MotionTestResult,
    /// Sampled strict penetration at a zero-time hit; touching alone is false.
    pub penetrating: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlideTestResult {
    pub target: EntityLifetime,
    pub request: SlideTest,
    pub end: KinematicPose,
    pub travel: [f32; 3],
    /// Original displacement minus actual endpoint travel, including blocked axes.
    pub remainder: [f32; 3],
    /// Projected displacement left when work stopped; distinct from remainder.
    pub remaining: [f32; 3],
    pub status: SlideStatus,
    pub unresolved: bool,
    pub segments: Vec<SlideSegment>,
}
impl SlideTestResult {
    /// Reconstruct decisions from retained samples, never resample live geometry.
    #[doc(hidden)]
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        let mut samples = self.segments.iter();
        let expected = resolve::<D>(&self.target, &self.request, |_| {
            samples.next().cloned().ok_or("Missing slide sample".into())
        })?;
        if samples.next().is_some() || expected != *self {
            return Err("Slide receipt disagrees with retained samples".into());
        }
        Ok(())
    }
}
/// Shared slide planning entry point for both dimensional physics adapters.
#[doc(hidden)]
pub fn test_slide<const D: u8>(
    target: &EntityLifetime,
    request: &SlideTest,
    mut test_motion: impl FnMut(&MotionTest) -> Result<MotionTestResult, String>,
    mut test_recovery: impl FnMut(
        &crate::recovery_test::RecoveryTest,
    ) -> Result<crate::recovery_test::RecoveryTestResult, String>,
) -> Result<SlideTestResult, String> {
    resolve::<D>(target, request, |motion| {
        let result = test_motion(motion)?;
        let penetrating = if result.hit.as_ref().is_some_and(|h| h.fraction == 0.) {
            test_recovery(&crate::recovery_test::RecoveryTest {
                from: motion.from.clone(),
                clearance: 0.,
                max_distance: 0.,
                max_iterations: 1,
            })?
            .initial_contacts
            .iter()
            .any(|c| c.separation < 0.)
        } else {
            false
        };
        Ok(SlideSegment {
            motion: result,
            penetrating,
        })
    })
}

/// Shared arithmetic for both dimensional adapters and static receipt validation.
#[doc(hidden)]
pub fn resolve<const D: u8>(
    target: &EntityLifetime,
    request: &SlideTest,
    mut sample: impl FnMut(&MotionTest) -> Result<SlideSegment, String>,
) -> Result<SlideTestResult, String> {
    request.validate::<D>()?;
    let mut from = request.from.clone();
    let mut remaining = Vec3::from_array(request.displacement);
    let mut planes = Vec::new();
    let mut segments = Vec::new();
    let mut status = SlideStatus::IterationLimit;
    for index in 0..request.max_slides {
        let q = request.motion(from.clone(), remaining.to_array());
        q.validate::<D>()?;
        let segment = sample(&q)?;
        validate_sample::<D>(target, &q, &segment)?;
        let m = &segment.motion;
        from = m.end.clone();
        let hit = m.hit.clone();
        let penetrating = segment.penetrating;
        let rest = Vec3::from_array(m.remainder);
        let moved = Vec3::from_array(m.travel);
        segments.push(segment);
        let Some(hit) = hit else {
            if moved == Vec3::ZERO && remaining.length() > SLIDE_TOLERANCE {
                remaining = rest;
                status = SlideStatus::Stalled;
            } else {
                remaining = Vec3::ZERO;
                status = SlideStatus::Complete;
            }
            break;
        };
        if penetrating {
            remaining = rest;
            status = if index == 0 {
                SlideStatus::InitialOverlap
            } else {
                SlideStatus::Stalled
            };
            break;
        }
        planes.push(Vec3::from_array(hit.normal));
        let projected = clip(rest, &planes);
        let unchanged = (projected - remaining).length() <= SLIDE_TOLERANCE;
        remaining = projected;
        if remaining.length() <= SLIDE_TOLERANCE {
            remaining = Vec3::ZERO;
            status = SlideStatus::Blocked;
            break;
        }
        if moved == Vec3::ZERO && unchanged {
            status = SlideStatus::Stalled;
            break;
        }
    }
    let travel = std::array::from_fn(|i| from.translation[i] - request.from.translation[i]);
    Ok(SlideTestResult {
        target: target.clone(),
        request: request.clone(),
        end: from,
        travel,
        remainder: std::array::from_fn(|i| request.displacement[i] - travel[i]),
        remaining: remaining.to_array(),
        status,
        unresolved: matches!(
            status,
            SlideStatus::InitialOverlap | SlideStatus::IterationLimit | SlideStatus::Stalled
        ),
        segments,
    })
}
fn validate_sample<const D: u8>(
    target: &EntityLifetime,
    q: &MotionTest,
    s: &SlideSegment,
) -> Result<(), String> {
    let m = &s.motion;
    m.end.validate::<D>()?;
    if &m.target != target
        || m.from != q.from
        || m.end.rotation != q.from.rotation
        || (0..3).any(|i| {
            m.travel[i] != m.end.translation[i] - q.from.translation[i]
                || m.remainder[i] != q.displacement[i] - m.travel[i]
        })
    {
        return Err("Invalid slide sample frame or travel".into());
    }
    if let Some(h) = &m.hit {
        h.validate::<D>()?;
        if h.collider.entity_id == target.entity_id {
            return Err("Slide cannot hit itself".into());
        }
    }
    if s.penetrating && !m.hit.as_ref().is_some_and(|h| h.fraction == 0.) {
        return Err("Penetration requires a zero-time slide contact".into());
    }
    // A sweep can only advance along its requested segment, with margin backoff.
    let v = Vec3::from_array(q.displacement);
    let fraction = m.hit.as_ref().map_or(1., |h| {
        if v.length() == 0. {
            0.
        } else {
            (h.fraction - q.margin / v.length()).max(0.)
        }
    });
    let expected = Vec3::from_array(q.from.translation) + v * fraction;
    if expected.to_array() != m.end.translation {
        return Err("Slide sample endpoint disagrees with sweep".into());
    }
    Ok(())
}
/// Closest feasible residual in the cone of retained contact planes. Enumerating
/// plane and pair intersections avoids alternating projections oscillating in corners.
fn clip(v: Vec3, planes: &[Vec3]) -> Vec3 {
    let feasible = |c: Vec3| planes.iter().all(|n| n.dot(c) >= -SLIDE_TOLERANCE);
    if feasible(v) {
        return v;
    }
    let mut best = Vec3::ZERO;
    let mut error = v.length_squared();
    let mut consider = |candidate: Vec3| {
        let distance = (candidate - v).length_squared();
        if candidate.is_finite() && feasible(candidate) && distance < error {
            best = candidate;
            error = distance;
        }
    };
    for (i, n) in planes.iter().enumerate() {
        consider(v - *n * (v.dot(*n) / n.length_squared()));
        for other in &planes[..i] {
            let axis = n.cross(*other);
            if axis.length_squared() > 1e-12 {
                consider(axis * (v.dot(axis) / axis.length_squared()));
            }
        }
    }
    best
}
