//! Translation extraction from independently advancing blend-graph leaves.
//! The output is intent in rig-local units; this module never moves a body.
use crate::{
    AnimationBlendGraph, AnimationBlendState, AnimationProperty, BlendClipState, Joint, Rig,
    RigClip,
};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, Transform};
use engine_model::{Diagnostic, ValidationContext};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const ROOT_MOTION: &str = "engine.root_motion@1";
pub const ROOT_MOTION_STATE: &str = "engine.root_motion_state@1";

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootMotion {
    /// A direct-child Joint of this entity's Rig, addressed by stable entity UUID.
    pub source_joint: String,
    /// Extract X/Y/Z translation independently. Rotation is never extracted.
    pub axes: [bool; 3],
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootMotionState {
    /// Rig-local displacement for this sample, not velocity or a world vector.
    pub delta: [f32; 3],
    /// Engine tick at which the output was sampled (before that tick completes).
    pub sampled_tick: u64,
    /// False for startup, explicit resampling, seeks, resets and paused updates.
    pub advanced: bool,
    /// Binding and previous clocks make restore validation independent of history.
    pub source_joint: String,
    pub axes: [bool; 3],
    pub previous_clips: BTreeMap<String, BlendClipState>,
}

fn convert_delta(world: &EngineWorld, id: &str, matrix: Mat4) -> Result<[f32; 3], String> {
    let output = world
        .get::<RootMotionState>(id)
        .ok_or("Entity has no root-motion output")?;
    let delta = matrix
        .transform_vector3(Vec3::from_array(output.delta))
        .to_array();
    if delta.iter().any(|value| !value.is_finite()) {
        return Err("Root-motion coordinate conversion produced nonfinite displacement".into());
    }
    Ok(delta)
}

/// Convert the last rig-local output into the owner's parent coordinates using
/// its current local scale and rotation. A nonphysical game may add this to the
/// owner's local translation. Check `sampled_tick` before consuming once per tick;
/// this read-only helper neither consumes output nor chooses collision behavior.
pub fn root_motion_parent_delta(world: &EngineWorld, id: &str) -> Result<[f32; 3], String> {
    let transform = world
        .get::<Transform>(id)
        .ok_or("Root-motion owner requires Transform for coordinate conversion")?;
    convert_delta(
        world,
        id,
        Mat4::from_scale_rotation_translation(
            Vec3::from_array(transform.scale),
            Quat::from_array(transform.rotation),
            Vec3::ZERO,
        ),
    )
}

/// Convert the last output through the owner's exact composed matrix, including
/// hierarchy scale/shear. Translation is excluded. A character/physics consumer
/// decides how to turn this desired world displacement into collision-aware motion.
pub fn root_motion_world_delta(world: &EngineWorld, id: &str) -> Result<[f32; 3], String> {
    convert_delta(world, id, world.world_matrix(id)?)
}

fn validate_definition(definition: &RootMotion) -> Result<(), String> {
    if !uuid::Uuid::parse_str(&definition.source_joint)
        .is_ok_and(|id| id.hyphenated().to_string() == definition.source_joint)
        || !definition.axes.iter().any(|axis| *axis)
    {
        return Err(
            "Root motion requires a canonical source joint UUID and at least one translation axis"
                .into(),
        );
    }
    Ok(())
}

fn validate_state(state: &RootMotionState) -> Result<(), String> {
    validate_definition(&RootMotion {
        source_joint: state.source_joint.clone(),
        axes: state.axes,
    })?;
    if state.sampled_tick > MAX_TICK
        || state.delta.iter().any(|value| !value.is_finite())
        || state.previous_clips.is_empty()
        || state.previous_clips.len() > 32
        || state.previous_clips.iter().any(|(id, clock)| {
            id.is_empty()
                || id.len() > 96
                || clock.clip.is_empty()
                || clock.clip.len() > 96
                || clock.position_ticks > 216000
                || clock.cycles > MAX_TICK
        })
    {
        return Err(
            "Root-motion output requires finite displacement and bounded tick/leaf clocks".into(),
        );
    }
    Ok(())
}

fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    for (id, entity) in &context.scene().entities {
        if !entity.components.contains_key(ROOT_MOTION) {
            continue;
        }
        let result = (|| -> Result<(), String> {
            let definition = context
                .decode::<RootMotion>(id, ROOT_MOTION)?
                .ok_or("Missing root-motion definition")?;
            if !entity.components.contains_key(crate::ANIMATION_BLEND_GRAPH) {
                return Err("Root motion requires AnimationBlendGraph playback; standalone Rig and AnimationMachine extraction are unsupported".into());
            }
            let source = context
                .scene()
                .entities
                .get(&definition.source_joint)
                .ok_or("Root-motion source joint does not exist")?;
            let joint = context
                .decode::<Joint>(&definition.source_joint, crate::JOINT)?
                .ok_or("Root-motion source must have Joint")?;
            if joint.rig != *id || source.parent.as_deref() != Some(id) {
                return Err("Root-motion source must be a direct-child Joint of the same Rig, so its translation is rig-local".into());
            }
            Ok(())
        })();
        if let Err(message) = result {
            errors.push(Diagnostic::new(
                "root_motion_mapping",
                format!("/entities/{id}/components/{ROOT_MOTION}"),
                message,
            ));
        }
    }
    errors
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<RootMotion>(ROOT_MOTION, json!({
        "requires": [crate::RIG, crate::ANIMATION_BLEND_GRAPH],
        "entity_references": ["/source_joint"],
        "description": "Translation-only graph root motion. Selected source axes are restored to Joint.rest in the visual pose; each leaf integrates its actual one-tick travel across loop seams, then the graph blends displacements. No automatic owner/body movement.",
        "fields": {
            "source_joint": {"type":"string", "format":"uuid", "description":"Direct-child Joint of this Rig"},
            "axes": {"type":"boolean_array", "length":3, "description":"Extract X/Y/Z; at least one true. Rig-local units, unaffected by owner rotation/scale."}
        },
        "control_policy":"Startup, seek, reset, explicit sample and pause emit zero; subsequent ordinary ticks integrate normally. No rotation, standalone Rig or AnimationMachine extraction."
    }), validate_definition)?;
    builder.register_component::<RootMotionState>(ROOT_MOTION_STATE, json!({
        "scope":"runtime", "requires":[ROOT_MOTION, crate::ANIMATION_BLEND_STATE],
        "description":"Checkpointed output. A consumer runs once after features.animation_blend, requires sampled_tick == context.tick, and owns applying delta. Reading does not consume; schedule multiple consumers deliberately.",
        "fields": {
            "delta":"Finite rig-local translation displacement [x,y,z], not velocity",
            "sampled_tick":{"type":"integer","maximum":MAX_TICK},
            "advanced":"True only for one ordinary graph clock advance",
            "source_joint":"Bound source UUID; must equal authored definition",
            "axes":"Bound authored translation axes",
            "previous_clips":"Exactly one prior clock per graph leaf; used to reconstruct and validate delta"
        },
        "initialization":"Created alongside graph sampling. Existing graph state requires matching output; restore rejects missing, inconsistent or tampered output."
    }), validate_state)?;
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<RootMotion>(ROOT_MOTION)?;
    registry.register_context_scene_validator("engine.root_motion.scene@1", validate_scene)?;
    Ok(())
}

fn source<'a>(
    world: &'a EngineWorld,
    id: &str,
    definition: &RootMotion,
) -> Result<&'a Joint, String> {
    validate_definition(definition)?;
    if world.get::<AnimationBlendGraph>(id).is_none() || world.get::<Rig>(id).is_none() {
        return Err("Root motion requires graph-owned Rig playback".into());
    }
    let joint = world
        .get::<Joint>(&definition.source_joint)
        .ok_or("Root-motion source must have Joint")?;
    if joint.rig != id || world.parent(&definition.source_joint) != Some(id) {
        return Err("Root-motion source must be a direct-child Joint of the same Rig".into());
    }
    Ok(joint)
}

fn translation(clip: &RigClip, joint: &Joint, tick: u32) -> Result<[f32; 3], String> {
    let Some(track) = clip.tracks.iter().find(|track| {
        track.joint == joint.name && track.property == AnimationProperty::Translation
    }) else {
        return Ok(joint.rest.translation);
    };
    crate::animation::sample_keyframes(AnimationProperty::Translation, &track.keys, tick)
        .try_into()
        .map_err(|_| "Root-motion translation track must have three channels".into())
}

fn leaf_delta(
    clip: &RigClip,
    joint: &Joint,
    previous: &BlendClipState,
    current: &BlendClipState,
) -> Result<[f32; 3], String> {
    if previous.clip != current.clip
        || previous.position_ticks > clip.duration_ticks
        || previous.cycles > MAX_TICK
        || (!clip.looped && previous.cycles != 0)
    {
        return Err("Root-motion previous clock disagrees with its clip".into());
    }
    let next = previous.position_ticks.saturating_add(1);
    let wrapped = clip.looped && next >= clip.duration_ticks;
    let expected_position = if wrapped {
        0
    } else {
        next.min(clip.duration_ticks)
    };
    let expected_cycles = if wrapped {
        previous
            .cycles
            .checked_add(1)
            .filter(|cycles| *cycles <= MAX_TICK)
            .ok_or("Root-motion cycle bound exceeded")?
    } else {
        previous.cycles
    };
    if current.position_ticks != expected_position || current.cycles != expected_cycles {
        return Err("Root-motion clocks must describe exactly one graph tick".into());
    }
    let before = translation(clip, joint, previous.position_ticks)?;
    let after = translation(clip, joint, current.position_ticks)?;
    if wrapped {
        // Integrate through the endpoint rather than subtracting the wrapped
        // pose: a locomotion clip must not jump backwards at its seam.
        let end = translation(clip, joint, clip.duration_ticks)?;
        let start = translation(clip, joint, 0)?;
        Ok(std::array::from_fn(|axis| {
            (end[axis] - before[axis]) + (after[axis] - start[axis])
        }))
    } else {
        Ok(std::array::from_fn(|axis| after[axis] - before[axis]))
    }
}

fn displacement(
    world: &EngineWorld,
    id: &str,
    definition: &RootMotion,
    state: &AnimationBlendState,
    previous: &BTreeMap<String, BlendClipState>,
    advanced: bool,
) -> Result<[f32; 3], String> {
    let joint = source(world, id, definition)?;
    if previous.len() != state.clips.len() || previous.keys().ne(state.clips.keys()) {
        return Err(
            "Root-motion previous clocks must contain exactly the current graph leaves".into(),
        );
    }
    if !advanced {
        if previous != &state.clips {
            return Err(
                "A root-motion discontinuity must retain matching clocks and zero delta".into(),
            );
        }
        return Ok([0.; 3]);
    }
    let rig = world.get::<Rig>(id).unwrap();
    let mut leaves = BTreeMap::new();
    for (node, clock) in &state.clips {
        let clip = rig
            .clips
            .get(&clock.clip)
            .ok_or("Root-motion clock has missing clip")?;
        leaves.insert(
            node.clone(),
            leaf_delta(clip, joint, &previous[node], clock)?,
        );
    }
    let mut delta = crate::animation_blend::evaluate_displacement(
        world.get::<AnimationBlendGraph>(id).unwrap(),
        &state.sampled_parameters,
        &joint.name,
        &leaves,
    )?;
    for (axis, value) in delta.iter_mut().enumerate() {
        if !definition.axes[axis] {
            *value = 0.;
        }
    }
    if delta.iter().any(|value| !value.is_finite()) {
        return Err("Root-motion graph produced a nonfinite displacement".into());
    }
    Ok(delta)
}

/// Keep the selected visual channels in place. Used by playback and restore
/// validation so root-motion extraction never weakens exact joint-pose checks.
pub(crate) fn strip_pose(
    world: &EngineWorld,
    id: &str,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<(), String> {
    let Some(definition) = world.get::<RootMotion>(id) else {
        return Ok(());
    };
    let joint = source(world, id, definition)?;
    let pose = poses
        .get_mut(&joint.name)
        .ok_or("Root-motion source is absent from sampled pose")?;
    for axis in 0..3 {
        if definition.axes[axis] {
            pose.translation[axis] = joint.rest.translation[axis];
        }
    }
    Ok(())
}

/// Prepare without mutating the world; graph sampling commits both components
/// only after all poses, clocks and derived output have passed validation.
pub(crate) fn prepare_sample(
    world: &EngineWorld,
    id: &str,
    state: &AnimationBlendState,
    previous: Option<&AnimationBlendState>,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<Option<RootMotionState>, String> {
    let Some(definition) = world.get::<RootMotion>(id) else {
        return Ok(None);
    };
    let output = make_output(world, id, definition, state, previous)?;
    strip_pose(world, id, poses)?;
    Ok(Some(output))
}

fn make_output(
    world: &EngineWorld,
    id: &str,
    definition: &RootMotion,
    state: &AnimationBlendState,
    previous: Option<&AnimationBlendState>,
) -> Result<RootMotionState, String> {
    let clocks = &previous.unwrap_or(state).clips;
    let output = RootMotionState {
        delta: displacement(world, id, definition, state, clocks, previous.is_some())?,
        sampled_tick: world.tick(),
        advanced: previous.is_some(),
        source_joint: definition.source_joint.clone(),
        axes: definition.axes,
        previous_clips: clocks.clone(),
    };
    validate_state(&output)?;
    Ok(output)
}

pub(crate) fn clear_output(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let Some(definition) = world.get::<RootMotion>(id) else {
        return Ok(());
    };
    let state = world
        .get::<AnimationBlendState>(id)
        .ok_or("Root motion requires initialized graph state")?;
    let output = make_output(world, id, definition, state, None)?;
    world.insert(id, output)
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    for id in world.query::<RootMotionState>() {
        if world.get::<RootMotion>(&id).is_none() {
            return Err("Root-motion output has no authored definition".into());
        }
    }
    for id in world.query::<RootMotion>() {
        let definition = world.get::<RootMotion>(&id).unwrap();
        source(world, &id, definition)?;
        let Some(state) = world.get::<AnimationBlendState>(&id) else {
            if world.get::<RootMotionState>(&id).is_some() {
                return Err("Root-motion output has no graph state".into());
            }
            continue; // A late-spawned graph may await its first sample.
        };
        let output = world
            .get::<RootMotionState>(&id)
            .ok_or("Initialized root-motion graph has no output")?;
        validate_state(output)?;
        if output.source_joint != definition.source_joint
            || output.axes != definition.axes
            || output.sampled_tick > world.tick()
            || output.sampled_tick < state.sampled_tick
            || (output.advanced && output.sampled_tick != state.sampled_tick)
        {
            return Err(
                "Root-motion output binding or sample tick disagrees with graph state".into(),
            );
        }
        let expected = displacement(
            world,
            &id,
            definition,
            state,
            &output.previous_clips,
            output.advanced,
        )?;
        if output.delta != expected {
            return Err(
                "Root-motion delta disagrees with checkpointed clocks and sampled parameters"
                    .into(),
            );
        }
    }
    Ok(())
}
