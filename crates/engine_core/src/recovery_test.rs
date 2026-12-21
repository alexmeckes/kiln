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

/// Shared bounded iterative overlap recovery solver for both 2D and 3D physics adapters.
#[doc(hidden)]
pub fn solve_recovery<const D: u8>(
    target: &EntityLifetime,
    request: &RecoveryTest,
    mut sample_contacts: impl FnMut([f32; 3], &mut u32) -> Result<Vec<RecoveryContact>, String>,
) -> Result<RecoveryTestResult, String> {
    let mut translation = request.from.translation;
    let mut pair_tests = 0;
    let mut contacts = sample_contacts(translation, &mut pair_tests)?;
    let initial_contacts = contacts.clone();
    let mut iterations = 0;
    let mut distance_used = 0.;
    let mut status = RecoveryStatus::IterationLimit;
    loop {
        if contacts
            .iter()
            .all(|c| request.clearance - c.separation <= RECOVERY_TOLERANCE)
        {
            status = RecoveryStatus::Satisfied;
            break;
        }
        if iterations == request.max_iterations {
            break;
        }
        let remaining = request.max_distance - distance_used;
        if remaining <= 0. {
            status = RecoveryStatus::DistanceLimit;
            break;
        }
        // Project each sampled separating plane in stable UUID/part order. A new
        // sample after every step catches conflicting planes and newly met shapes.
        let mut delta = [0.0f32; 3];
        for c in &contacts {
            let dot = if D == 2 {
                glam::Vec2::new(c.normal[0], c.normal[1]).dot(glam::Vec2::new(delta[0], delta[1]))
            } else {
                glam::Vec3::from_array(c.normal).dot(glam::Vec3::from_array(delta))
            };
            let deficit = request.clearance - c.separation - dot;
            if deficit > RECOVERY_TOLERANCE {
                for (d, n) in delta.iter_mut().zip(c.normal).take(usize::from(D)) {
                    *d += n * deficit;
                }
            }
        }
        let len_of = |v: [f32; 3]| {
            if D == 2 {
                glam::Vec2::new(v[0], v[1]).length()
            } else {
                glam::Vec3::from_array(v).length()
            }
        };
        let length = len_of(delta);
        if !length.is_finite() {
            return Err("Recovery correction is nonfinite".into());
        }
        if length == 0. {
            status = RecoveryStatus::Stalled;
            break;
        }
        if length > remaining {
            let scale = remaining / length;
            for component in &mut delta[..usize::from(D)] {
                *component *= scale;
            }
        }
        let mut next_translation = translation;
        for (dst, d) in next_translation.iter_mut().zip(delta).take(usize::from(D)) {
            *dst += d;
        }
        if next_translation[..usize::from(D)]
            .iter()
            .any(|v| v.abs() > 100000.)
        {
            status = RecoveryStatus::PositionLimit;
            break;
        }
        let actual = len_of(std::array::from_fn(|i| {
            next_translation[i] - translation[i]
        }));
        if actual == 0. {
            status = RecoveryStatus::Stalled;
            break;
        }
        // Enforce the actual rounded path budget, not just the proposed vector.
        if distance_used + actual > request.max_distance {
            status = RecoveryStatus::DistanceLimit;
            break;
        }
        translation = next_translation;
        distance_used += actual;
        iterations += 1;
        contacts = sample_contacts(translation, &mut pair_tests)?;
    }
    Ok(RecoveryTestResult {
        target: target.clone(),
        from: request.from.clone(),
        end: KinematicPose {
            translation,
            rotation: request.from.rotation,
        },
        correction: std::array::from_fn(|i| translation[i] - request.from.translation[i]),
        initial_contacts,
        remaining_contacts: contacts,
        status,
        unresolved: status != RecoveryStatus::Satisfied,
        iterations,
        distance_used,
        pair_tests,
    })
}
