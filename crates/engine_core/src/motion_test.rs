//! Read-only, fixed-orientation body motion queries. Results are observations,
//! not commands, reservations or a guarantee about a later solver boundary.
use crate::{
    deferred_commands::EntityLifetime,
    kinematic_commands::{KinematicCommand, KinematicHit, KinematicPose},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionTest {
    /// Hypothetical body origin/orientation in world space. Admitted scale stays fixed.
    pub from: KinematicPose,
    pub displacement: [f32; 3],
    /// Backoff along displacement in meters, 0..1; does not inflate the collider.
    pub margin: f32,
}
impl MotionTest {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        self.from.validate::<D>()?;
        KinematicCommand::MoveAndCollide {
            displacement: self.displacement,
            margin: self.margin,
        }
        .validate::<D>()?;
        if (0..3).any(|i| (self.from.translation[i] + self.displacement[i]).abs() > 100000.) {
            return Err("Motion test endpoint exceeds world bounds".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionTestResult {
    /// Source incarnation at sampling time; retained results never follow replacements.
    pub target: EntityLifetime,
    pub from: KinematicPose,
    pub end: KinematicPose,
    /// Endpoint minus start; small floating-point remainders are possible on clear paths.
    pub travel: [f32; 3],
    pub remainder: [f32; 3],
    pub hit: Option<KinematicHit>,
}
