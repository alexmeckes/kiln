//! Saved, bounded intent for dimensional rigid-body adapters. All vectors are
//! world-space XYZ; the XY adapter requires planar translation and Z-only torque.
use crate::{EngineBuilder, EngineWorld, MAX_TICK, deferred_commands::EntityLifetime};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_BODY_COMMANDS: usize = 128;
pub const MAX_FORCE_BINDINGS: usize = 128;
pub const fn body_controls_name<const D: u8>() -> &'static str {
    if D == 2 {
        "engine.physics2d.body_controls@1"
    } else {
        "engine.physics.body_controls@1"
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BodyCommand {
    Impulse {
        impulse: [f32; 3],
        point: Option<[f32; 3]>,
    },
    AngularImpulse {
        impulse: [f32; 3],
    },
    SetVelocity {
        linear: [f32; 3],
        angular: [f32; 3],
    },
    /// Replace this body's persistent world-space center force and torque.
    SetForces {
        force: [f32; 3],
        torque: [f32; 3],
    },
    ClearForces,
    Wake,
}
impl BodyCommand {
    pub fn validate<const D: u8>(&self) -> Result<(), String> {
        let vector = |v: &[f32; 3], angular: bool, bound: f32| {
            v.iter().all(|x| x.is_finite() && x.abs() <= bound)
                && (D != 2
                    || if angular {
                        v[0] == 0. && v[1] == 0.
                    } else {
                        v[2] == 0.
                    })
        };
        let valid = match self {
            Self::Impulse { impulse, point } => {
                vector(impulse, false, 100000.)
                    && point.as_ref().is_none_or(|p| vector(p, false, 100000.))
            }
            Self::AngularImpulse { impulse } => vector(impulse, true, 100000.),
            Self::SetVelocity { linear, angular } => {
                vector(linear, false, 1000.) && vector(angular, true, 1000.)
            }
            Self::SetForces { force, torque } => {
                vector(force, false, 100000.) && vector(torque, true, 100000.)
            }
            Self::ClearForces | Self::Wake => true,
        };
        if [2, 3].contains(&D) && valid {
            Ok(())
        } else {
            Err("Invalid body command dimension, vector or numeric bound".into())
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BodyCommandId(u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyCommandOutcome {
    Applied,
    Cancelled,
    TargetExpired,
    UnsupportedBody,
    VelocityOutOfRange,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyCommandRecord {
    pub id: BodyCommandId,
    pub target: EntityLifetime,
    pub command: BodyCommand,
    /// None is pending. Completed records remain until explicitly acknowledged.
    pub outcome: Option<BodyCommandOutcome>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyForces {
    pub target: EntityLifetime,
    pub force: [f32; 3],
    pub torque: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyMotion {
    pub target: EntityLifetime,
    pub linear: [f32; 3],
    pub angular: [f32; 3],
    pub sleeping: bool,
}
/// Internal solver-adapter state; consumers use the read-only inspection API.
#[doc(hidden)]
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BodyControls<const D: u8> {
    pub serial: u64,
    pub records: Vec<BodyCommandRecord>,
    pub forces: BTreeMap<String, BodyForces>,
}
fn validate<const D: u8>(s: &BodyControls<D>) -> Result<(), String> {
    if ![2, 3].contains(&D)
        || s.serial > MAX_TICK
        || s.records.len() > MAX_BODY_COMMANDS
        || s.forces.len() > MAX_FORCE_BINDINGS
    {
        return Err("Body control capacity exceeded".into());
    }
    let mut last = 0;
    let mut reserved: BTreeSet<_> = s.forces.keys().cloned().collect();
    for record in &s.records {
        record.command.validate::<D>()?;
        if record.id.0 <= last || record.id.0 > s.serial {
            return Err("Invalid body command sequence".into());
        }
        last = record.id.0;
        if record.outcome.is_none() && matches!(record.command, BodyCommand::SetForces { .. }) {
            reserved.insert(record.target.entity_id.clone());
        }
    }
    if reserved.len() > MAX_FORCE_BINDINGS {
        return Err("Body force reservation capacity exceeded".into());
    }
    for (id, force) in &s.forces {
        if id != &force.target.entity_id || (force.force == [0.; 3] && force.torque == [0.; 3]) {
            return Err("Invalid body force binding".into());
        }
        BodyCommand::SetForces {
            force: force.force,
            torque: force.torque,
        }
        .validate::<D>()?;
    }
    Ok(())
}
fn validate_world<const D: u8>(w: &EngineWorld) -> Result<(), String> {
    let s = w
        .resource::<BodyControls<D>>()
        .ok_or("Missing body controls")?;
    validate(s)?;
    for target in s
        .records
        .iter()
        .map(|r| &r.target)
        .chain(s.forces.values().map(|f| &f.target))
    {
        w.validate_entity_lifetime_history(target)?;
    }
    Ok(())
}
#[doc(hidden)]
pub fn register_body_controls<const D: u8>(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_resource(
        body_controls_name::<D>(),
        BodyControls::<D>::default(),
        validate::<D>,
    )?;
    b.registry
        .resources
        .get_mut(body_controls_name::<D>())
        .unwrap()
        .descriptor["body_control_contract"] = serde_json::json!({
        "version":1,"dimension":D,"max_commands":MAX_BODY_COMMANDS,"max_force_bindings":MAX_FORCE_BINDINGS,
        "timing":"next_dimensional_solver_step_after_reconciliation","coordinates":"world_xyz_xy_requires_z_zero_and_angular_z_only",
        "commands":["impulse","angular_impulse","set_velocity","set_forces","clear_forces","wake"],
        "forces":"persistent_replacement_not_accumulation","lifetime":"target_incarnation","receipts":"explicit_acknowledgement"
    });
    b.add_resource_gated_restore_validator::<BodyControls<D>>(validate_world::<D>);
    Ok(())
}
#[doc(hidden)]
pub fn enqueue_body_command<const D: u8>(
    w: &mut EngineWorld,
    target: &EntityLifetime,
    command: BodyCommand,
) -> Result<BodyCommandId, String> {
    command.validate::<D>()?;
    if w.entity_lifetime(&target.entity_id).as_ref() != Some(target) {
        return Err("Body command target incarnation expired".into());
    }
    let mut next = w
        .resource::<BodyControls<D>>()
        .ok_or("Missing dimensional physics plugin")?
        .clone();
    let id = BodyCommandId(
        next.serial
            .checked_add(1)
            .filter(|v| *v <= MAX_TICK)
            .ok_or("Body command IDs exhausted")?,
    );
    next.serial = id.0;
    next.records.push(BodyCommandRecord {
        id,
        target: target.clone(),
        command,
        outcome: None,
    });
    validate(&next)?;
    *w.resource_mut::<BodyControls<D>>().unwrap() = next;
    Ok(id)
}
pub fn body_command_record<const D: u8>(
    w: &EngineWorld,
    id: BodyCommandId,
) -> Option<&BodyCommandRecord> {
    w.resource::<BodyControls<D>>()?
        .records
        .iter()
        .find(|r| r.id == id)
}
pub fn body_forces<'a, const D: u8>(w: &'a EngineWorld, id: &str) -> Option<&'a BodyForces> {
    w.resource::<BodyControls<D>>()?.forces.get(id)
}
pub fn cancel_body_command<const D: u8>(
    w: &mut EngineWorld,
    id: BodyCommandId,
) -> Result<bool, String> {
    let r = w
        .resource_mut::<BodyControls<D>>()
        .and_then(|s| s.records.iter_mut().find(|r| r.id == id))
        .ok_or("Unknown body command")?;
    if r.outcome.is_some() {
        return Ok(false);
    }
    r.outcome = Some(BodyCommandOutcome::Cancelled);
    Ok(true)
}
pub fn acknowledge_body_command<const D: u8>(
    w: &mut EngineWorld,
    id: BodyCommandId,
) -> Result<(), String> {
    let s = w
        .resource_mut::<BodyControls<D>>()
        .ok_or("Missing body controls")?;
    let index = s
        .records
        .iter()
        .position(|r| r.id == id)
        .ok_or("Unknown body command")?;
    if s.records[index].outcome.is_none() {
        return Err("Body command is still pending".into());
    }
    s.records.remove(index);
    Ok(())
}
/// Build a detached intent candidate. The adapter stages each backend body too,
/// then publishes both candidates before stepping. Restore never calls this.
#[doc(hidden)]
pub fn prepare_body_controls<const D: u8>(
    w: &EngineWorld,
    mut eligible: impl FnMut(&str) -> bool,
    mut apply: impl FnMut(&str, &BodyCommand) -> Result<(), BodyCommandOutcome>,
) -> Result<BodyControls<D>, String> {
    let mut next = w
        .resource::<BodyControls<D>>()
        .ok_or("Missing body controls")?
        .clone();
    next.forces
        .retain(|id, f| w.entity_lifetime(id).as_ref() == Some(&f.target) && eligible(id));
    for record in &mut next.records {
        if record.outcome.is_some() {
            continue;
        }
        let id = &record.target.entity_id;
        if w.entity_lifetime(id).as_ref() != Some(&record.target) {
            record.outcome = Some(BodyCommandOutcome::TargetExpired);
            continue;
        }
        if !eligible(id) {
            record.outcome = Some(BodyCommandOutcome::UnsupportedBody);
            continue;
        }
        if !w.is_entity_active(id) {
            continue;
        }
        match apply(id, &record.command) {
            Err(outcome) => record.outcome = Some(outcome),
            Ok(()) => {
                match record.command {
                    BodyCommand::SetForces { force, torque }
                        if force != [0.; 3] || torque != [0.; 3] =>
                    {
                        next.forces.insert(
                            id.clone(),
                            BodyForces {
                                target: record.target.clone(),
                                force,
                                torque,
                            },
                        );
                    }
                    BodyCommand::SetForces { .. } | BodyCommand::ClearForces => {
                        next.forces.remove(id);
                    }
                    _ => {}
                }
                record.outcome = Some(BodyCommandOutcome::Applied);
            }
        }
    }
    validate(&next)?;
    Ok(next)
}
