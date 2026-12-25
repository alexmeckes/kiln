//! Bounded ordinary-entity transform ownership with captured, replayable samples.
//! Dependencies include the complete owner-parent and target ancestor chains.
//!
//! This module owns registration and lifecycle. `math` solves captured frames;
//! `validation` checks configuration, saved samples and transform authority.
mod math;
mod validation;

use math::{decompose, matrix, solve};
pub(crate) use validation::{EXTRA_PHYSICAL, owns};
use validation::{
    scene_check, validate, validate_state, world_check, world_check_read, world_matrix_live,
    world_matrix_read,
};

use crate::sequence_targets::SequenceTargetRegistry;
use engine_core::damping::{AngularDampingSettings, DampingSettings};
use engine_core::deferred_commands::EntityLifetime;
use engine_core::{Component, EngineBuilder, EngineWorld, TickContext, Transform};
use engine_model::Diagnostic;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const TRANSFORM_CONSTRAINT: &str = "engine.transform_constraint@1";
pub const TRANSFORM_CONSTRAINT_STATE: &str = "engine.transform_constraint_state@1";
pub const MAX_TRANSFORM_CONSTRAINTS: usize = 128;
const TRANSFORM: &str = "engine.transform3d@1";
fn one() -> f32 {
    1.
}
fn yes() -> bool {
    true
}
fn identity_rotation() -> [f32; 4] {
    [0., 0., 0., 1.]
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyPosition {
    /// Offset in world meters, independent of target rotation and scale.
    #[serde(default)]
    pub offset: [f32; 3],
    /// Optional critically damped world-position following; requires weight one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damping: Option<DampingSettings>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TransformConstraintRotation {
    /// Maps an orthonormal local forward/up frame to target direction/world up.
    Aim {
        local_forward: [f32; 3],
        local_up: [f32; 3],
        world_up: [f32; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        damping: Option<AngularDampingSettings>,
    },
    /// Target world orientation multiplied by an explicit local quaternion offset.
    Copy {
        #[serde(default = "identity_rotation")]
        offset: [f32; 4],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        damping: Option<AngularDampingSettings>,
    },
}

impl TransformConstraintRotation {
    pub fn damping(&self) -> Option<AngularDampingSettings> {
        match self {
            Self::Aim { damping, .. } | Self::Copy { damping, .. } => *damping,
        }
    }
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformConstraint {
    pub target: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "one")]
    pub weight: f32,
    #[serde(default)]
    pub position: Option<CopyPosition>,
    #[serde(default)]
    pub rotation: Option<TransformConstraintRotation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransformConstraintStatus {
    Ready,
    SourceChanged,
    TargetExpired,
    DegenerateAim,
}

/// Captured world-space momentum for replay without reading a live target.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformDampingSample {
    pub dt: f32,
    pub input_velocity: [f32; 3],
    pub output_velocity: [f32; 3],
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformConstraintState {
    pub owner: EntityLifetime,
    pub target: EntityLifetime,
    /// All configuration is pinned until explicit reset, including enabled/weight.
    pub sampled: TransformConstraint,
    pub sampled_tick: u64,
    pub input_local: Transform,
    pub owner_world: Transform,
    pub parent_world: Transform,
    pub target_world: Transform,
    pub output_local: Transform,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damping: Option<TransformDampingSample>,
    /// World angular velocity in radians/second, with the same captured tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angular_damping: Option<TransformDampingSample>,
    /// False at initialization/reset; these operations never move the owner.
    pub applied: bool,
    pub status: TransformConstraintStatus,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<TransformConstraint>(TRANSFORM_CONSTRAINT,json!({
        "requires":[TRANSFORM],"entity_references":["/target"],
        "retain_entity_references_on_delete":true,
        "description":"Ordinary nonphysical entity world-space copy position and/or aim/copy rotation. Owns declared channels even disabled/weight zero; preserves local scale. All config edits require explicit reset. Topological complete staged sampling after movement/animation, before cameras/trails. Target incarnation expiry latches; never silently rebinds. No expression graph or physical movement.",
        "limits":{"constraints":MAX_TRANSFORM_CONSTRAINTS},
        "fields":{"target":{"type":"string","format":"uuid"},"enabled":{"type":"boolean","default":true},"weight":{"type":"number","minimum":0,"maximum":1,"default":1},"position":{"offset":"world meters [x,y,z], default zero","damping":{"optional":true,"requires_weight":1,"response_seconds":{"minimum":0.001,"maximum":60},"max_speed":{"minimum":0.001,"maximum":100000},"description":"Critically damped position with saved world velocity. Response defines omega=2/seconds; speed caps analytic displacement/dt and velocity magnitude. Explicit reset clears momentum."}},"rotation":{"optional":true,"aim":"{kind:aim,local_forward:unit xyz,local_up:orthogonal unit xyz,world_up:unit xyz}","copy":"{kind:copy,offset:normalized XYZW default identity}","damping":{"optional":true,"requires_weight":1,"response_seconds":{"minimum":0.001,"maximum":60},"max_angular_speed":{"minimum":0.001,"maximum":100000,"unit":"radians/second"},"description":"Shortest world rotation error with saved angular velocity. Explicit reset clears momentum; degenerate aim holds orientation and momentum."}}}
    }),validate)?;
    builder.register_component::<TransformConstraintState>(TRANSFORM_CONSTRAINT_STATE,json!({
        "scope":"runtime","requires":[TRANSFORM_CONSTRAINT,TRANSFORM],
        "description":"Historical owner/target incarnation pins, immutable source config and captured local/world input frames, exact local output, sampled tick/status. Replay validates captures without resampling live transforms or rewriting later edits. Initial/reset state is unapplied.",
        "fields":{"owner":"entity lifetime","target":"entity lifetime","sampled":"TransformConstraint","sampled_tick":"tick","input_local":"Transform","owner_world":"Transform","parent_world":"Transform","target_world":"Transform","output_local":"Transform","damping":"optional captured {dt,input_velocity:world xyz,output_velocity:world xyz}; required exactly when sampled.position.damping exists","angular_damping":"optional captured {dt,input_velocity:world radians/second xyz,output_velocity:world radians/second xyz}; required exactly when sampled.rotation.damping exists","applied":"boolean","status":{"enum":["ready","source_changed","target_expired","degenerate_aim"]}}
    }),validate_state)?;
    let descriptors = builder
        .extension::<SequenceTargetRegistry>()
        .ok_or("Register sequence targets before constraints")?
        .descriptors();
    builder.model_registry_mut().register_scene_validator(
        "engine.transform_constraints.scene@1",
        move |scene| {
            scene_check(scene, &descriptors)
                .err()
                .map(|e| Diagnostic::new("transform_constraint_authority", "/entities", e))
                .into_iter()
                .collect()
        },
    )?;
    Ok(())
}

fn world_order(world: &EngineWorld) -> Result<Vec<String>, String> {
    let descriptors = world
        .extension::<SequenceTargetRegistry>()
        .ok_or("Missing sequence target registry")?
        .descriptors();
    world_check(world, &descriptors)
}
fn new_state(world: &EngineWorld, id: &str) -> Result<TransformConstraintState, String> {
    let c = world
        .get::<TransformConstraint>(id)
        .ok_or("Missing transform constraint")?
        .clone();
    validate(&c)?;
    let parent_world = world
        .parent(id)
        .map(|p| world.world_matrix(p))
        .transpose()?
        .map(decompose)
        .transpose()?
        .unwrap_or_default();
    let input_local = world
        .get::<Transform>(id)
        .ok_or("Constraint requires local transform")?
        .clone();
    let state = TransformConstraintState {
        owner: world
            .entity_lifetime(id)
            .ok_or("Missing constraint owner")?,
        target: world
            .entity_lifetime(&c.target)
            .filter(|_| world.get::<Transform>(&c.target).is_some())
            .ok_or("Constraint reset requires live target transform")?,
        sampled_tick: world.tick(),
        owner_world: decompose(world.world_matrix(id)?)?,
        target_world: decompose(world.world_matrix(&c.target)?)?,
        damping: c
            .position
            .as_ref()
            .and_then(|p| p.damping)
            .map(|_| TransformDampingSample::default()),
        angular_damping: c
            .rotation
            .as_ref()
            .and_then(|r| r.damping())
            .map(|_| TransformDampingSample::default()),
        sampled: c,
        input_local: input_local.clone(),
        parent_world,
        output_local: input_local,
        applied: false,
        status: TransformConstraintStatus::Ready,
    };
    validate_state(&state)?;
    Ok(state)
}
/// Adopts current configuration/target and clears damping velocity without moving.
/// Use after teleporting the owner when prior world-space momentum should be discarded.
/// Call before features.transform_constraints; failed reset preserves prior state.
pub fn reset_transform_constraint(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    world_order(world)?;
    crate::runtime_tweens::validate_target_authority(world)?;
    let state = new_state(world, id)?;
    world.insert(id, state)
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<TransformConstraint>() {
        return Ok(());
    }
    let ids = world.query::<TransformConstraint>();
    if ids.is_empty() {
        return Ok(());
    }
    world_order(world)?;
    crate::runtime_tweens::validate_target_authority(world)?;
    let states: Result<Vec<_>, String> = ids
        .into_iter()
        .filter(|id| world.get::<TransformConstraintState>(id).is_none())
        .map(|id| new_state(world, &id).map(|s| (id, s)))
        .collect();
    for (id, s) in states? {
        world.insert(&id, s)?;
    }
    Ok(())
}
fn world_order_read(world: &engine_core::ReadWorld<'_>) -> Result<Vec<String>, String> {
    let descriptors = world
        .extension::<SequenceTargetRegistry>()
        .ok_or("Missing sequence target registry")?
        .descriptors();
    world_check_read(world, &descriptors)
}
fn new_state_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
) -> Result<TransformConstraintState, String> {
    let c = world
        .get::<TransformConstraint>(id)?
        .ok_or("Missing transform constraint")?
        .clone();
    validate(&c)?;
    let parent_world = world
        .parent(id)?
        .map(|p| world.world_matrix(p))
        .transpose()?
        .map(decompose)
        .transpose()?
        .unwrap_or_default();
    let input_local = world
        .get::<Transform>(id)?
        .ok_or("Constraint requires local transform")?
        .clone();
    let state = TransformConstraintState {
        owner: world
            .entity_lifetime(id)?
            .ok_or("Missing constraint owner")?,
        target: world
            .entity_lifetime(&c.target)?
            .filter(|_| world.get::<Transform>(&c.target).ok().flatten().is_some())
            .ok_or("Constraint reset requires live target transform")?,
        sampled_tick: world.tick(),
        owner_world: decompose(world.world_matrix(id)?)?,
        target_world: decompose(world.world_matrix(&c.target)?)?,
        damping: c
            .position
            .as_ref()
            .and_then(|p| p.damping)
            .map(|_| TransformDampingSample::default()),
        angular_damping: c
            .rotation
            .as_ref()
            .and_then(|r| r.damping())
            .map(|_| TransformDampingSample::default()),
        sampled: c,
        input_local: input_local.clone(),
        parent_world,
        output_local: input_local,
        applied: false,
        status: TransformConstraintStatus::Ready,
    };
    validate_state(&state)?;
    Ok(state)
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    ctx: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if ctx.dt <= 0.
        || !world.has_component_type::<TransformConstraint>()
        || world
            .iter_handles::<TransformConstraint>()?
            .next()
            .is_none()
    {
        return Ok(());
    }
    let order = world_order_read(world)?;
    crate::runtime_tweens::validate_target_authority_read(world)?;
    let mut outputs = BTreeMap::new();
    let mut output_handles: Vec<(engine_core::EntityHandle, Transform)> = Vec::new();
    let mut states: Vec<(engine_core::EntityHandle, TransformConstraintState)> = Vec::new();
    for id in order {
        let Some(handle) = world.entity_handle(&id)? else {
            continue;
        };
        if !world.is_entity_active_by_handle(handle)? {
            continue;
        }
        let c = world.get_by_handle::<TransformConstraint>(handle)?.unwrap();
        let mut s = match world.get_by_handle::<TransformConstraintState>(handle)? {
            Some(existing) => existing.clone(),
            None => new_state_read(world, &id)?,
        };
        if world.entity_lifetime(&id)?.as_ref() != Some(&s.owner) {
            return Err("Constraint owner incarnation differs".into());
        }
        if matches!(
            s.status,
            TransformConstraintStatus::SourceChanged | TransformConstraintStatus::TargetExpired
        ) {
            continue;
        }
        if *c != s.sampled {
            s.status = TransformConstraintStatus::SourceChanged;
        } else if world.entity_lifetime(&s.target.entity_id)?.as_ref() != Some(&s.target)
            || world
                .entity_handle(&s.target.entity_id)?
                .and_then(|h| world.get_by_handle::<Transform>(h).ok().flatten())
                .is_none()
        {
            s.status = TransformConstraintStatus::TargetExpired;
        } else if c.enabled && c.weight > 0. {
            s.input_local = world
                .get_by_handle::<Transform>(handle)?
                .ok_or("Missing constraint transform")?
                .clone();
            s.parent_world = world
                .parent_by_handle(handle)?
                .map(|p| world_matrix_read(world, p, &outputs))
                .transpose()?
                .map(decompose)
                .transpose()?
                .unwrap_or_default();
            s.owner_world = decompose(matrix(&s.parent_world) * matrix(&s.input_local))?;
            s.target_world = decompose(world_matrix_read(world, &c.target, &outputs)?)?;
            s.sampled_tick = ctx.tick;
            for damping in [&mut s.damping, &mut s.angular_damping]
                .into_iter()
                .flatten()
            {
                damping.input_velocity = damping.output_velocity;
                damping.dt = ctx.dt;
            }
            let solved = solve(&s)?;
            if let Some(damping) = &mut s.damping {
                damping.output_velocity =
                    solved.velocity.ok_or("Missing solved damping velocity")?;
            }
            if let Some(damping) = &mut s.angular_damping {
                damping.output_velocity = solved
                    .angular_velocity
                    .ok_or("Missing solved angular velocity")?;
            }
            s.output_local = solved.output.clone();
            s.applied = true;
            s.status = if solved.degenerate {
                TransformConstraintStatus::DegenerateAim
            } else {
                TransformConstraintStatus::Ready
            };
            output_handles.push((handle, solved.output.clone()));
            outputs.insert(id.clone(), solved.output);
        }
        validate_state(&s)?;
        states.push((handle, s));
    }
    if !output_handles.is_empty() {
        out.set_components_by_handle(output_handles)?;
    }
    if !states.is_empty() {
        out.set_components_by_handle(states)?;
    }
    Ok(())
}

pub(crate) fn update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    if ctx.dt <= 0.
        || !world.has_component_type::<TransformConstraint>()
        || world.iter::<TransformConstraint>().next().is_none()
    {
        return Ok(());
    }
    let order = world_order(world)?;
    crate::runtime_tweens::validate_target_authority(world)?;
    let mut outputs = BTreeMap::new();
    let mut output_handles: Vec<(engine_core::EntityHandle, Transform)> = Vec::new();
    let mut states = vec![];
    for id in order {
        let Some(handle) = world.entity_handle(&id) else {
            continue;
        };
        if !world
            .entity_view_by_handle(handle)
            .is_some_and(|v| v.is_active())
        {
            continue;
        }
        let c = world.get_by_handle::<TransformConstraint>(handle).unwrap();
        let mut s = world
            .get_by_handle::<TransformConstraintState>(handle)
            .cloned()
            .map(Ok)
            .unwrap_or_else(|| new_state(world, &id))?;
        if world.entity_lifetime(&id).as_ref() != Some(&s.owner) {
            return Err("Constraint owner incarnation differs".into());
        }
        if matches!(
            s.status,
            TransformConstraintStatus::SourceChanged | TransformConstraintStatus::TargetExpired
        ) {
            continue;
        }
        if *c != s.sampled {
            s.status = TransformConstraintStatus::SourceChanged;
        } else if world.entity_lifetime(&s.target.entity_id).as_ref() != Some(&s.target)
            || world
                .entity_handle(&s.target.entity_id)
                .and_then(|h| world.get_by_handle::<Transform>(h))
                .is_none()
        {
            s.status = TransformConstraintStatus::TargetExpired;
        } else if c.enabled && c.weight > 0. {
            s.input_local = world
                .get_by_handle::<Transform>(handle)
                .ok_or("Missing constraint transform")?
                .clone();
            s.parent_world = world
                .parent_by_handle(handle)
                .map(|p| world_matrix_live(world, p, &outputs))
                .transpose()?
                .map(decompose)
                .transpose()?
                .unwrap_or_default();
            s.owner_world = decompose(matrix(&s.parent_world) * matrix(&s.input_local))?;
            s.target_world = decompose(world_matrix_live(world, &c.target, &outputs)?)?;
            s.sampled_tick = ctx.tick;
            for damping in [&mut s.damping, &mut s.angular_damping]
                .into_iter()
                .flatten()
            {
                damping.input_velocity = damping.output_velocity;
                damping.dt = ctx.dt;
            }
            let solved = solve(&s)?;
            if let Some(damping) = &mut s.damping {
                damping.output_velocity =
                    solved.velocity.ok_or("Missing solved damping velocity")?;
            }
            if let Some(damping) = &mut s.angular_damping {
                damping.output_velocity = solved
                    .angular_velocity
                    .ok_or("Missing solved angular velocity")?;
            }
            s.output_local = solved.output.clone();
            s.applied = true;
            s.status = if solved.degenerate {
                TransformConstraintStatus::DegenerateAim
            } else {
                TransformConstraintStatus::Ready
            };
            output_handles.push((handle, solved.output.clone()));
            outputs.insert(id.clone(), solved.output);
        }
        validate_state(&s)?;
        states.push((handle, id, s));
    }
    // All dependency reads, authority, frame bounds and outputs succeeded before
    // any write. These typed replacements cannot fail after this preflight.
    for (handle, output) in output_handles {
        *world.get_mut_by_handle::<Transform>(handle).unwrap() = output;
    }
    for (handle, id, s) in states {
        if let Some(slot) = world.get_mut_by_handle::<TransformConstraintState>(handle) {
            *slot = s;
        } else {
            world.insert(&id, s)?;
        }
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if (!world.has_component_type::<TransformConstraint>()
        || world.iter_handles::<TransformConstraint>().next().is_none())
        && (!world.has_component_type::<TransformConstraintState>()
            || world
                .iter_handles::<TransformConstraintState>()
                .next()
                .is_none())
    {
        return Ok(());
    }
    world_order(world)?;
    for (handle, _) in world.iter_handles::<TransformConstraint>() {
        let id = world.entity_id(handle).unwrap();
        let s = world
            .get_by_handle::<TransformConstraintState>(handle)
            .ok_or("Constraint missing saved state; restore cannot initialize it")?;
        validate_state(s)?;
        world.validate_entity_lifetime_history(&s.owner)?;
        world.validate_entity_lifetime_history(&s.target)?;
        if world.entity_lifetime(id).as_ref() != Some(&s.owner) || s.sampled_tick > world.tick() {
            return Err("Constraint saved owner or sampled tick differs".into());
        }
    }
    Ok(())
}
