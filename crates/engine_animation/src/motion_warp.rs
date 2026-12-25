//! Bounded endpoint correction of planar animation intent. Physics remains the
//! movement authority; a blocked endpoint is an observed residual, not a teleport.
use crate::{ROOT_MOTION, RootMotion, RootMotionState};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, TickContext};
use engine_model::Diagnostic;
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub const MOTION_WARP: &str = "engine.motion_warp@1";
pub const MOTION_WARP_STATE: &str = "engine.motion_warp_state@1";
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionWarp {
    pub target: String,
    /// Change generation to start a new window or change its configuration.
    pub generation: u32,
    pub duration_ticks: u32,
    pub expected_translation: [f32; 3],
    pub expected_yaw: f32,
    /// World units per tick; zero disables translation correction.
    pub max_translation_correction: f32,
    /// Radians per tick; zero disables turn correction.
    pub max_yaw_correction: f32,
    pub enabled: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WarpProgress {
    pub elapsed: u32,
    pub start_frame: [[f32; 4]; 4],
    pub raw_world_sum: [f32; 3],
    pub raw_yaw_sum: f32,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionWarpState {
    pub sampled: MotionWarp,
    pub source: RootMotionState,
    pub sampled_tick: u64,
    pub rig_frame: [[f32; 4]; 4],
    pub target_frame: [[f32; 4]; 4],
    pub before: Option<WarpProgress>,
    pub progress: Option<WarpProgress>,
    pub local_delta: [f32; 3],
    pub delta_yaw: f32,
    pub translation_correction: [f32; 3],
    pub yaw_correction: f32,
    pub endpoint_error: [f32; 3],
    pub capped: bool,
}
fn definition(d: &MotionWarp) -> Result<(), String> {
    if !uuid::Uuid::parse_str(&d.target).is_ok_and(|id| id.to_string() == d.target)
        || !(1..=3600).contains(&d.duration_ticks)
        || !point(d.expected_translation)
        || d.expected_translation[1] != 0.
        || !d.expected_yaw.is_finite()
        || d.expected_yaw.abs() > std::f32::consts::TAU
        || !d.max_translation_correction.is_finite()
        || !(0. ..=100.).contains(&d.max_translation_correction)
        || !d.max_yaw_correction.is_finite()
        || !(0. ..=std::f32::consts::PI).contains(&d.max_yaw_correction)
    {
        return Err("Motion warp requires canonical target,1..3600 ticks, bounded planar expected travel/yaw and correction caps".into());
    }
    Ok(())
}
fn point(v: [f32; 3]) -> bool {
    v.iter().all(|v| v.is_finite() && v.abs() <= 100000.)
}
fn frame(v: [[f32; 4]; 4]) -> Result<Mat4, String> {
    let m = Mat4::from_cols_array_2d(&v);
    crate::root_motion::uniform_frame(m)?;
    if v.iter().flatten().any(|v| v.abs() > 100000.)
        || m.x_axis.w != 0.
        || m.y_axis.w != 0.
        || m.z_axis.w != 0.
        || m.w_axis.w != 1.
        || (m.y_axis.truncate().normalize() - Vec3::Y).length_squared() > 1e-8
    {
        return Err(
            "Motion warp requires bounded affine positive uniform world-Y-up frames".into(),
        );
    }
    Ok(m)
}
fn heading(m: Mat4) -> f32 {
    let z = m.z_axis;
    libm::atan2f(z.x, z.z)
}
fn wrap(v: f32) -> f32 {
    (v + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}
fn progress_valid(p: &WarpProgress, d: &MotionWarp) -> Result<(), String> {
    frame(p.start_frame)?;
    if p.elapsed > d.duration_ticks
        || !point(p.raw_world_sum)
        || !p.raw_yaw_sum.is_finite()
        || p.raw_yaw_sum.abs() > 23000.
    {
        return Err("Invalid motion warp progress".into());
    }
    Ok(())
}
fn inputs_valid(s: &MotionWarpState) -> Result<(), String> {
    definition(&s.sampled)?;
    crate::root_motion::validate_state(&s.source)?;
    frame(s.rig_frame)?;
    frame(s.target_frame)?;
    if s.sampled_tick > MAX_TICK
        || s.source.sampled_tick > s.sampled_tick
        || s.source.rotation
        || s.source.axes != [true, false, true]
        || (!s.source.yaw && (s.sampled.expected_yaw != 0. || s.sampled.max_yaw_correction != 0.))
    {
        return Err("Warp requires a current planar root-motion source and yaw extraction for turn correction".into());
    }
    if let Some(p) = &s.before {
        progress_valid(p, &s.sampled)?;
    }
    Ok(())
}
fn reduce(mut s: MotionWarpState) -> Result<MotionWarpState, String> {
    inputs_valid(&s)?;
    s.local_delta = s.source.delta;
    s.delta_yaw = s.source.delta_yaw;
    s.translation_correction = [0.; 3];
    s.yaw_correction = 0.;
    s.capped = false;
    s.progress = s.before.clone();
    let rig = frame(s.rig_frame)?;
    let target = frame(s.target_frame)?;
    let mut error = target.w_axis.truncate() - rig.w_axis.truncate();
    error.y = 0.;
    s.endpoint_error = error.to_array();
    if s.sampled.enabled && s.source.advanced && s.source.sampled_tick == s.sampled_tick {
        let mut p = s.before.clone().unwrap_or(WarpProgress {
            elapsed: 0,
            start_frame: s.rig_frame,
            raw_world_sum: [0.; 3],
            raw_yaw_sum: 0.,
        });
        if p.elapsed < s.sampled.duration_ticks {
            let remaining = (s.sampled.duration_ticks - p.elapsed) as f32;
            let expected = frame(p.start_frame)?
                .transform_vector3(Vec3::from_array(s.sampled.expected_translation))
                - Vec3::from_array(p.raw_world_sum);
            let wanted = (error - expected) / remaining;
            let correction = wanted.clamp_length_max(s.sampled.max_translation_correction);
            let yaw_wanted =
                wrap(heading(target) - heading(rig) - (s.sampled.expected_yaw - p.raw_yaw_sum))
                    / remaining;
            let yaw = yaw_wanted.clamp(-s.sampled.max_yaw_correction, s.sampled.max_yaw_correction);
            let raw = rig.transform_vector3(Vec3::from_array(s.source.delta));
            s.local_delta = (Vec3::from_array(s.source.delta)
                + rig.inverse().transform_vector3(correction))
            .to_array();
            s.delta_yaw += yaw;
            s.translation_correction = correction.to_array();
            s.yaw_correction = yaw;
            s.capped = correction != wanted || yaw != yaw_wanted;
            p.elapsed += 1;
            p.raw_world_sum = (Vec3::from_array(p.raw_world_sum) + raw).to_array();
            p.raw_yaw_sum += s.source.delta_yaw;
            progress_valid(&p, &s.sampled)?;
            s.progress = Some(p);
        }
    }
    if !point(s.local_delta)
        || !point(s.endpoint_error)
        || !s.delta_yaw.is_finite()
        || s.delta_yaw.abs() > crate::MAX_ROOT_MOTION_YAW
    {
        return Err("Warped intent exceeds displacement/turn bounds".into());
    }
    Ok(s)
}
fn state_valid(s: &MotionWarpState) -> Result<(), String> {
    if reduce(s.clone())? != *s {
        return Err("Motion warp output disagrees with replayed sampled inputs".into());
    }
    Ok(())
}
fn target_frame<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    target: &str,
) -> Result<[[f32; 4]; 4], String> {
    if world.get::<engine_core::Transform>(target)?.is_none() {
        return Err("Warp target requires Transform".into());
    }
    let mut current = Some(target);
    let mut seen = std::collections::BTreeSet::new();
    let mut count = 0usize;
    while let Some(node) = current {
        if !seen.insert(node) || count > 256 {
            return Err("IK hierarchy is cyclic or exceeds 256 ancestors".into());
        }
        if node == id || world.get::<crate::Joint>(node)?.is_some() {
            return Err("Warp target must be outside the animated rig hierarchy".into());
        }
        count += 1;
        current = world.parent(node)?;
    }
    let m = world.world_matrix(target)?.to_cols_array_2d();
    frame(m)?;
    Ok(m)
}

fn compute_motion_warp<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    d: &MotionWarp,
) -> Result<MotionWarpState, String> {
    definition(d)?;
    let source = world
        .get::<RootMotionState>(id)?
        .ok_or("Warp requires sampled RootMotion")?
        .clone();
    let previous = world.get::<MotionWarpState>(id)?;
    if let Some(p) = previous
        && p.sampled.generation == d.generation
        && p.sampled != *d
    {
        return Err("Change motion-warp generation when changing its definition".into());
    }
    let before = previous
        .filter(|p| p.sampled.generation == d.generation)
        .and_then(|p| {
            if p.sampled_tick == world.tick() {
                p.before.clone()
            } else {
                p.progress.clone()
            }
        });
    reduce(MotionWarpState {
        sampled: d.clone(),
        source,
        sampled_tick: world.tick(),
        rig_frame: world.world_matrix(id)?.to_cols_array_2d(),
        target_frame: target_frame(world, id, &d.target)?,
        before,
        progress: None,
        local_delta: [0.; 3],
        delta_yaw: 0.,
        translation_correction: [0.; 3],
        yaw_correction: 0.,
        endpoint_error: [0.; 3],
        capped: false,
    })
}

/// Resample the modifier after animation and before its one movement consumer.
/// Same-tick resampling replaces that sample; it cannot advance the window twice.
pub fn sample_motion_warp(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let d = world
        .get::<MotionWarp>(id)
        .ok_or("Missing MotionWarp")?
        .clone();
    let s = compute_motion_warp(world, id, &d)?;
    world.insert(id, s)
}
/// Shared local intent for custom consumers and the optional physics bridge.
/// Raw extraction remains available in RootMotionState for diagnostics.
pub fn resolved_root_motion_intent(
    world: &EngineWorld,
    id: &str,
) -> Result<([f32; 3], f32), String> {
    let raw = world
        .get::<RootMotionState>(id)
        .ok_or("Missing root-motion output")?;
    if raw.rotation {
        return Err("Yaw-only root-motion consumer cannot consume full rotation; use resolved_root_motion_pose_intent".into());
    }
    if world.get::<MotionWarp>(id).is_some() {
        let s = world
            .get::<MotionWarpState>(id)
            .ok_or("Warp has not been sampled after animation")?;
        state_valid(s)?;
        if &s.source != raw {
            return Err("Motion warp is stale; sample after animation before consuming".into());
        }
        Ok((s.local_delta, s.delta_yaw))
    } else {
        Ok((raw.delta, raw.delta_yaw))
    }
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<MotionWarp>() {
        return Ok(());
    }
    let ids = world.query::<MotionWarp>();
    if ids.len() > 16 {
        return Err("At most16 motion-warp rigs per scene".into());
    }
    for id in ids {
        if world.get::<MotionWarpState>(&id).is_none() {
            sample_motion_warp(world, &id)?;
        }
    }
    Ok(())
}
pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<MotionWarp>() {
        return Ok(());
    }
    let ids = world.query::<MotionWarp>();
    if ids.len() > 16 {
        return Err("At most16 motion-warp rigs per scene".into());
    }
    for id in ids {
        sample_motion_warp(world, &id)?;
    }
    Ok(())
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<MotionWarp>() {
        return Ok(());
    }
    let mut updates = Vec::new();
    let mut count = 0usize;
    for (handle, d) in world.iter_handles::<MotionWarp>()? {
        count += 1;
        if count > 16 {
            return Err("At most16 motion-warp rigs per scene".into());
        }
        let id = world
            .entity_id(handle)?
            .ok_or("Unknown motion warp entity")?;
        let s = compute_motion_warp(world, id, d)?;
        updates.push((handle, s));
    }
    if !updates.is_empty() {
        out.set_components_by_handle(updates)?;
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let has_warp = world.has_component_type::<MotionWarp>();
    let has_state = world.has_component_type::<MotionWarpState>();
    if !has_warp && !has_state {
        return Ok(());
    }
    if has_warp {
        let mut count = 0usize;
        for (view, d) in world.iter_views_with::<MotionWarp>() {
            count += 1;
            if count > 16 {
                return Err("At most16 motion-warp rigs per scene".into());
            }
            let id = view.id();
            definition(d)?;
            target_frame(world, id, &d.target)?;
            frame(world.world_matrix(id)?.to_cols_array_2d())?;
            let s = view
                .get::<MotionWarpState>()
                .ok_or("Missing sampled warp state")?;
            if s.sampled_tick > world.tick()
                || (s.sampled.generation == d.generation && s.sampled != *d)
            {
                return Err(
                    "Warp definition changed without a new generation or invalid future clock"
                        .into(),
                );
            }
            resolved_root_motion_intent(world, id)?;
        }
    }
    if has_state {
        for (view, _) in world.iter_views_with::<MotionWarpState>() {
            if view.get::<MotionWarp>().is_none() {
                return Err("Orphan warp state".into());
            }
        }
    }
    Ok(())
}
fn motion_warp_runtime_eligible(d: &MotionWarp) -> bool {
    d.expected_translation.iter().all(|&v| crate::wire_f32(v))
        && crate::wire_f32(d.expected_yaw)
        && crate::wire_f32(d.max_translation_correction)
        && crate::wire_f32(d.max_yaw_correction)
}

fn warp_progress_runtime_eligible(p: &WarpProgress) -> bool {
    p.start_frame.iter().flatten().all(|&v| crate::wire_f32(v))
        && p.raw_world_sum.iter().all(|&v| crate::wire_f32(v))
        && crate::wire_f32(p.raw_yaw_sum)
}

fn motion_warp_state_runtime_eligible(s: &MotionWarpState) -> bool {
    motion_warp_runtime_eligible(&s.sampled)
        && s.source.delta.iter().all(|&v| crate::wire_f32(v))
        && crate::wire_u64(s.source.sampled_tick)
        && crate::wire_f32(s.source.delta_yaw)
        && s.source.delta_rotation.iter().all(|&v| crate::wire_f32(v))
        && s.source
            .previous_clips
            .values()
            .all(|c| crate::wire_u64(c.cycles))
        && crate::wire_u64(s.sampled_tick)
        && s.rig_frame.iter().flatten().all(|&v| crate::wire_f32(v))
        && s.target_frame.iter().flatten().all(|&v| crate::wire_f32(v))
        && s.before.as_ref().is_none_or(warp_progress_runtime_eligible)
        && s.progress
            .as_ref()
            .is_none_or(warp_progress_runtime_eligible)
        && s.local_delta.iter().all(|&v| crate::wire_f32(v))
        && crate::wire_f32(s.delta_yaw)
        && s.translation_correction.iter().all(|&v| crate::wire_f32(v))
        && crate::wire_f32(s.yaw_correction)
        && s.endpoint_error.iter().all(|&v| crate::wire_f32(v))
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<MotionWarp>(MOTION_WARP,json!({"requires":[ROOT_MOTION],"entity_references":["/target"],"description":"Bounded planar endpoint intent correction. Increment generation to restart/change configuration; enabled=false cancels correction. No body movement or guaranteed arrival.","fields":{"target":"external Transform UUID","generation":"u32","duration_ticks":"1..3600","expected_translation":"complete authored planar local travel","expected_yaw":"complete authored yaw, radians","max_translation_correction":"world units/tick,0..100","max_yaw_correction":"radians/tick,0..pi","enabled":"bool"}}),definition)?;
    builder.register_component::<MotionWarpState>(MOTION_WARP_STATE,json!({"scope":"runtime","requires":[MOTION_WARP],"description":"Sampled raw source, frames, prior/current progress, resolved intent, caps and endpoint error. Exact reducer replay on restore."}),state_valid)?;
    builder.enable_runtime_component_validation::<MotionWarp>(
        MOTION_WARP,
        motion_warp_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<MotionWarp>(MOTION_WARP)?;
    builder.enable_runtime_component_validation::<MotionWarpState>(
        MOTION_WARP_STATE,
        motion_warp_state_runtime_eligible,
    )?;
    builder.enable_runtime_component_hash::<MotionWarpState>(MOTION_WARP_STATE)?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.motion_warp.scene@1", |context| {
            let mut errors = Vec::new();
            if context
                .scene()
                .entities
                .values()
                .filter(|e| e.components.contains_key(MOTION_WARP))
                .count()
                > 16
            {
                return vec![Diagnostic::new(
                    "motion_warp",
                    "/entities",
                    "At most16 motion-warp rigs per scene",
                )];
            }
            for (id, e) in &context.scene().entities {
                if !e.components.contains_key(MOTION_WARP) {
                    continue;
                }
                let result = (|| -> Result<(), String> {
                    let d = context
                        .decode::<MotionWarp>(id, MOTION_WARP)?
                        .ok_or("Missing warp")?;
                    let raw = context
                        .decode::<RootMotion>(id, ROOT_MOTION)?
                        .ok_or("Warp requires RootMotion")?;
                    if raw.rotation
                        || raw.axes != [true, false, true]
                        || (!raw.yaw && (d.expected_yaw != 0. || d.max_yaw_correction != 0.))
                    {
                        return Err("Warp requires planar extraction; turns require yaw".into());
                    }
                    let mut current = Some(d.target.as_str());
                    let mut depth = 0;
                    while let Some(a) = current {
                        depth += 1;
                        let node = context
                            .scene()
                            .entities
                            .get(a)
                            .ok_or("Missing warp target ancestor")?;
                        if a == id || depth > 256 || node.components.contains_key(crate::JOINT) {
                            return Err("Warp target must be external to animated hierarchy".into());
                        }
                        let t = context
                            .decode::<engine_core::Transform>(a, "engine.transform3d@1")?
                            .ok_or("Warp target ancestors require Transform")?;
                        crate::ik::uniform(&t)?;
                        current = node.parent.as_deref();
                    }
                    Ok(())
                })();
                if let Err(message) = result {
                    errors.push(Diagnostic::new(
                        "motion_warp",
                        format!("/entities/{id}"),
                        message,
                    ));
                }
            }
            errors
        })?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_watch(
            "engine.motion_warp.scene@1",
            &[MOTION_WARP, ROOT_MOTION, engine_model::TRANSFORM],
            &[],
            true,
            true,
        )?;
    Ok(())
}
