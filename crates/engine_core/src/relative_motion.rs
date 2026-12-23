//! Read-only translation trajectories for two admitted physical bodies.
use crate::{
    EngineWorld,
    deferred_commands::EntityLifetime,
    kinematic_commands::{KinematicHit, KinematicPose},
    motion_test::MotionTest,
};
use serde::{Deserialize, Serialize};

pub const MAX_RELATIVE_PAIR_TESTS: u32 = 65536;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyMotionPath {
    pub body: EntityLifetime,
    /// World body origin/orientation; admitted scale and collider offsets stay fixed.
    pub from: KinematicPose,
    /// Translation over the common normalized interval [0, 1].
    pub displacement: [f32; 3],
}
impl BodyMotionPath {
    pub fn pose_at(&self, fraction: f32) -> KinematicPose {
        KinematicPose {
            translation: std::array::from_fn(|i| {
                self.from.translation[i] + self.displacement[i] * fraction
            }),
            rotation: self.from.rotation,
        }
    }
    fn validate<const D: u8>(&self) -> Result<(), String> {
        MotionTest {
            from: self.from.clone(),
            displacement: self.displacement,
            margin: 0.,
        }
        .validate::<D>()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeMotionTest {
    pub a: BodyMotionPath,
    pub b: BodyMotionPath,
    /// Counts every child pair after whole-body broadphase, including AABB misses.
    pub max_pair_tests: u32,
}
impl RelativeMotionTest {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        self.a.validate::<D>()?;
        self.b.validate::<D>()?;
        if self.a.body.entity_id == self.b.body.entity_id
            || !(1..=MAX_RELATIVE_PAIR_TESTS).contains(&self.max_pair_tests)
        {
            return Err("Relative motion requires distinct bodies and 1..65536 pair tests".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelativeMotionFilter {
    Inactive,
    Sensor,
    CollisionGroups,
    Exception,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeMotionHit {
    pub fraction: f32,
    pub pose_a: KinematicPose,
    pub pose_b: KinematicPose,
    /// Closest witnesses and outward normals, all in world space at impact.
    pub point_a: [f32; 3],
    pub point_b: [f32; 3],
    pub normal_a: [f32; 3],
    pub normal_b: [f32; 3],
    /// Stable admitted child order; zero for a single convex collider.
    pub part_a: u32,
    pub part_b: u32,
    /// Strict geometric penetration at the start; touching alone is false.
    pub penetrating: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelativeMotionResult {
    /// Historical provenance; neither pin follows a replacement entity.
    pub request: RelativeMotionTest,
    pub filtered: Option<RelativeMotionFilter>,
    pub hit: Option<RelativeMotionHit>,
    pub pair_tests: u32,
}
impl RelativeMotionResult {
    /// Structural validation only. Never resamples current geometry on restore.
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        self.request.validate::<D>()?;
        if self.pair_tests > self.request.max_pair_tests
            || (self.filtered.is_some() && (self.hit.is_some() || self.pair_tests != 0))
        {
            return Err("Invalid relative motion work or filter result".into());
        }
        if let Some(h) = &self.hit {
            if self.pair_tests == 0
                || h.part_a >= self.pair_tests
                || h.part_b >= self.pair_tests
                || (h.penetrating && h.fraction != 0.)
                || h.pose_a != self.request.a.pose_at(h.fraction)
                || h.pose_b != self.request.b.pose_at(h.fraction)
            {
                return Err("Invalid relative motion impact poses".into());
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
    /// A saved observation may reference destroyed bodies, but never future incarnations.
    pub fn validate_history<const D: u8>(&self, world: &EngineWorld) -> Result<(), String> {
        self.validate::<D>()?;
        world.validate_entity_lifetime_history(&self.request.a.body)?;
        world.validate_entity_lifetime_history(&self.request.b.body)
    }
}

/// Dimension-neutral relative motion hit candidate returned by a backend pair test.
#[doc(hidden)]
pub struct RelativeMotionCandidate {
    pub fraction: f32,
    pub point_a: [f32; 3],
    pub point_b: [f32; 3],
    pub normal_a: [f32; 3],
    pub normal_b: [f32; 3],
    pub penetrating: bool,
}

/// Shared convex child-pair enumeration, budget enforcement, and hit selection for 2D/3D adapters.
#[doc(hidden)]
pub fn resolve_relative_motion<const D: u8>(
    request: &RelativeMotionTest,
    a_len: usize,
    b_len: usize,
    mut test_pair: impl FnMut(usize, usize) -> Result<Option<RelativeMotionCandidate>, String>,
) -> Result<RelativeMotionResult, String> {
    let mut result = RelativeMotionResult {
        request: request.clone(),
        filtered: None,
        hit: None,
        pair_tests: 0,
    };
    // Complete enumeration even after a zero-time hit: never disguise an
    // exhausted work budget as a complete earliest-hit observation.
    for ia in 0..a_len {
        for ib in 0..b_len {
            if result.pair_tests == request.max_pair_tests {
                return Err("Relative motion pair-test budget exceeded".into());
            }
            result.pair_tests += 1;
            if let Some(c) = test_pair(ia, ib)?
                && result
                    .hit
                    .as_ref()
                    .is_none_or(|old| c.fraction < old.fraction)
            {
                result.hit = Some(RelativeMotionHit {
                    fraction: c.fraction,
                    pose_a: request.a.pose_at(c.fraction),
                    pose_b: request.b.pose_at(c.fraction),
                    point_a: c.point_a,
                    point_b: c.point_b,
                    normal_a: c.normal_a,
                    normal_b: c.normal_b,
                    part_a: ia as u32,
                    part_b: ib as u32,
                    penetrating: c.penetrating,
                });
            }
        }
    }
    result.validate::<D>()?;
    Ok(result)
}
