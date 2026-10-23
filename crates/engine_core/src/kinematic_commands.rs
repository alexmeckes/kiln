//! Bounded, incarnation-pinned one-step kinematic movement. Dimensional adapters
//! own solver admission; restore validates historical intent without executing it.
use crate::{EngineBuilder, EngineWorld, MAX_TICK, deferred_commands::EntityLifetime};
use serde::{Deserialize, Serialize};

pub const MAX_KINEMATIC_COMMANDS: usize = 128;
pub const fn kinematic_commands_name<const D: u8>() -> &'static str {
    if D == 2 {
        "engine.physics2d.kinematic_commands@1"
    } else {
        "engine.physics.kinematic_commands@1"
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicPose {
    pub translation: [f32; 3],
    /// Normalized world-space XYZW quaternion; XY requires X=Y=0.
    pub rotation: [f32; 4],
}
impl KinematicPose {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        let norm: f32 = self.rotation.iter().map(|v| v * v).sum();
        if ![2, 3].contains(&D)
            || !self
                .translation
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 100000.)
            || !self.rotation.iter().all(|v| v.is_finite())
            || (norm - 1.).abs() > 0.0001
            || (D == 2
                && (self.translation[2] != 0. || self.rotation[0] != 0. || self.rotation[1] != 0.))
        {
            return Err("Kinematic pose requires bounded world coordinates and normalized dimensional rotation".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KinematicCommand {
    /// Reach this world pose at the end of the next accepted solver step.
    MoveTo { pose: KinematicPose },
    /// Set this world pose before integration, with zero travel velocity.
    Teleport { pose: KinematicPose },
}
impl KinematicCommand {
    pub fn pose(&self) -> &KinematicPose {
        match self {
            Self::MoveTo { pose } | Self::Teleport { pose } => pose,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KinematicCommandId(u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KinematicOutcome {
    Applied,
    Cancelled,
    TargetExpired,
    UnsupportedBody,
    VelocityOutOfRange,
    PoseOutOfRange,
    Superseded,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicMotion {
    pub end: KinematicPose,
    /// Solver velocity during this step; the command holds at its endpoint afterwards.
    pub linear: [f32; 3],
    pub angular: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicRecord {
    pub id: KinematicCommandId,
    pub target: EntityLifetime,
    pub command: KinematicCommand,
    pub outcome: Option<KinematicOutcome>,
    pub motion: Option<KinematicMotion>,
}
#[doc(hidden)]
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KinematicCommands<const D: u8> {
    pub serial: u64,
    pub records: Vec<KinematicRecord>,
}
#[doc(hidden)]
pub fn validate<const D: u8>(state: &KinematicCommands<D>) -> Result<(), String> {
    if ![2, 3].contains(&D)
        || state.serial > MAX_TICK
        || state.records.len() > MAX_KINEMATIC_COMMANDS
    {
        return Err("Kinematic command capacity exceeded".into());
    }
    let mut last = 0;
    for r in &state.records {
        r.command.pose().validate::<D>()?;
        if r.id.0 <= last || r.id.0 > state.serial {
            return Err("Invalid kinematic command sequence".into());
        }
        last = r.id.0;
        if (r.outcome == Some(KinematicOutcome::Applied)) != r.motion.is_some() {
            return Err("Kinematic receipt/motion mismatch".into());
        }
        if let Some(m) = &r.motion {
            m.end.validate::<D>()?;
            crate::body_controls::BodyCommand::SetVelocity {
                linear: m.linear,
                angular: m.angular,
            }
            .validate::<D>()?;
            if matches!(r.command, KinematicCommand::Teleport { .. })
                && (m.linear != [0.; 3] || m.angular != [0.; 3])
            {
                return Err("Teleport receipt contains travel velocity".into());
            }
        }
    }
    Ok(())
}
#[doc(hidden)]
pub fn register_kinematic_commands<const D: u8>(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_resource(
        kinematic_commands_name::<D>(),
        KinematicCommands::<D>::default(),
        validate::<D>,
    )?;
    b.registry
        .resources
        .get_mut(kinematic_commands_name::<D>())
        .unwrap()
        .descriptor["kinematic_contract"] = serde_json::json!({"version":1,"dimension":D,"commands":["move_to","teleport"],"max_commands":MAX_KINEMATIC_COMMANDS,"timing":"next_positive_solver_step","authority":"ordinary_kinematic_only","coordinates":"world_xyz_xy_z_zero","completion":"one_step_then_hold","receipts":"explicit_acknowledgement"});
    b.add_restore_validator(|w| {
        let s = w
            .resource::<KinematicCommands<D>>()
            .ok_or("Missing kinematic commands")?;
        validate(s)?;
        for r in &s.records {
            w.validate_entity_lifetime_history(&r.target)?;
        }
        Ok(())
    });
    Ok(())
}
#[doc(hidden)]
pub fn enqueue<const D: u8>(
    w: &mut EngineWorld,
    target: &EntityLifetime,
    command: KinematicCommand,
) -> Result<KinematicCommandId, String> {
    command.pose().validate::<D>()?;
    if w.entity_lifetime(&target.entity_id).as_ref() != Some(target) {
        return Err("Kinematic target incarnation expired".into());
    }
    let mut next = w
        .resource::<KinematicCommands<D>>()
        .ok_or("Missing dimensional physics plugin")?
        .clone();
    let id = KinematicCommandId(
        next.serial
            .checked_add(1)
            .filter(|v| *v <= MAX_TICK)
            .ok_or("Kinematic command IDs exhausted")?,
    );
    next.serial = id.0;
    next.records.push(KinematicRecord {
        id,
        target: target.clone(),
        command,
        outcome: None,
        motion: None,
    });
    validate(&next)?;
    *w.resource_mut::<KinematicCommands<D>>().unwrap() = next;
    Ok(id)
}
pub fn kinematic_command_record<const D: u8>(
    w: &EngineWorld,
    id: KinematicCommandId,
) -> Option<&KinematicRecord> {
    w.resource::<KinematicCommands<D>>()?
        .records
        .iter()
        .find(|r| r.id == id)
}
pub fn cancel_kinematic_command<const D: u8>(
    w: &mut EngineWorld,
    id: KinematicCommandId,
) -> Result<bool, String> {
    let r = w
        .resource_mut::<KinematicCommands<D>>()
        .and_then(|s| s.records.iter_mut().find(|r| r.id == id))
        .ok_or("Unknown kinematic command")?;
    if r.outcome.is_some() {
        return Ok(false);
    }
    r.outcome = Some(KinematicOutcome::Cancelled);
    Ok(true)
}
pub fn acknowledge_kinematic_command<const D: u8>(
    w: &mut EngineWorld,
    id: KinematicCommandId,
) -> Result<(), String> {
    let s = w
        .resource_mut::<KinematicCommands<D>>()
        .ok_or("Missing kinematic commands")?;
    let i = s
        .records
        .iter()
        .position(|r| r.id == id)
        .ok_or("Unknown kinematic command")?;
    if s.records[i].outcome.is_none() {
        return Err("Kinematic command is pending".into());
    }
    s.records.remove(i);
    Ok(())
}
