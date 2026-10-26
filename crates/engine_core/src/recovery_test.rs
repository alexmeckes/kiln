//! Explicit read-only overlap recovery. Suggestions never mutate physical state.
use crate::{
    deferred_commands::EntityLifetime,
    kinematic_commands::{KinematicHit, KinematicPose},
};
use serde::{Deserialize, Serialize};
pub const MAX_RECOVERY_CONTACTS: usize = 64;
pub const MAX_RECOVERY_PAIR_TESTS: u32 = 65536;
pub const RECOVERY_TOLERANCE: f32 = 0.00001;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryTest {
    pub from: KinematicPose,
    /// Desired geometric separation in meters, 0..1 (not a sweep backoff).
    pub clearance: f32,
    /// Total length of hypothetical correction steps, 0..10 meters.
    pub max_distance: f32,
    /// At most 16 correction steps; each is followed by a complete contact sample.
    pub max_iterations: u8,
}
impl RecoveryTest {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        self.from.validate::<D>()?;
        if !self.clearance.is_finite()
            || !(0. ..=1.).contains(&self.clearance)
            || !self.max_distance.is_finite()
            || !(0. ..=10.).contains(&self.max_distance)
            || !(1..=16).contains(&self.max_iterations)
        {
            return Err(
                "Recovery requires clearance 0..1, distance 0..10 and iterations 1..16".into(),
            );
        }
        Ok(())
    }
}
/// One closest contact per source convex part / blocker part pair, not a full
/// solver manifold. Noncompound blockers (including meshes) use collider_part=None.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryContact {
    pub collider: EntityLifetime,
    pub source_part: u32,
    pub collider_part: Option<u32>,
    pub point: [f32; 3],
    pub query_point: [f32; 3],
    /// Outward unit normal on the blocker, in world space.
    pub normal: [f32; 3],
    /// Signed geometric distance: negative means penetration.
    pub separation: f32,
}
impl RecoveryContact {
    #[doc(hidden)]
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        KinematicHit {
            collider: self.collider.clone(),
            fraction: 0.,
            point: self.point,
            normal: self.normal,
            started_overlapping: true,
        }
        .validate::<D>()?;
        if !self.separation.is_finite()
            || self.separation.abs() > 1_000_000_000.
            || self
                .query_point
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 1_000_000_000.)
            || (D == 2 && self.query_point[2] != 0.)
        {
            return Err("Invalid recovery contact".into());
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryStatus {
    Satisfied,
    DistanceLimit,
    IterationLimit,
    Stalled,
    PositionLimit,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryTestResult {
    pub target: EntityLifetime,
    pub from: KinematicPose,
    pub end: KinematicPose,
    pub correction: [f32; 3],
    pub initial_contacts: Vec<RecoveryContact>,
    pub remaining_contacts: Vec<RecoveryContact>,
    pub status: RecoveryStatus,
    /// True if final clearance is not satisfied within RECOVERY_TOLERANCE.
    pub unresolved: bool,
    pub iterations: u8,
    pub distance_used: f32,
    pub pair_tests: u32,
}

impl RecoveryTestResult {
    /// Validate retained structure and budgets without refreshing its geometry.
    pub fn validate<const D: u8>(&self, request: &RecoveryTest) -> Result<(), String> {
        request.validate::<D>()?;
        self.from.validate::<D>()?;
        self.end.validate::<D>()?;
        if self.from != request.from
            || self.end.rotation != self.from.rotation
            || self.correction
                != std::array::from_fn(|i| self.end.translation[i] - self.from.translation[i])
            || !self.distance_used.is_finite()
            || self.distance_used < 0.
            || self.distance_used > request.max_distance
            || glam::Vec3::from_array(self.correction).length()
                > self.distance_used + RECOVERY_TOLERANCE
            || self.iterations > request.max_iterations
            || self.pair_tests > MAX_RECOVERY_PAIR_TESTS
            || self.initial_contacts.len() > MAX_RECOVERY_CONTACTS
            || self.remaining_contacts.len() > MAX_RECOVERY_CONTACTS
            || self.unresolved != (self.status != RecoveryStatus::Satisfied)
            || self.unresolved
                == self
                    .remaining_contacts
                    .iter()
                    .all(|c| request.clearance - c.separation <= RECOVERY_TOLERANCE)
            || (self.iterations == 0
                && (self.distance_used != 0.
                    || self.from != self.end
                    || self.initial_contacts != self.remaining_contacts))
        {
            return Err("Invalid retained recovery observation".into());
        }
        for contacts in [&self.initial_contacts, &self.remaining_contacts] {
            for c in contacts {
                c.validate::<D>()?;
                if c.collider == self.target {
                    return Err("Recovery cannot contact its own body".into());
                }
            }
        }
        Ok(())
    }
}
