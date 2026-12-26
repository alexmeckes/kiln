//! Translation and optional yaw/full quaternion extraction from independently advancing graph leaves.
//! The output is intent in rig-local units; this module never moves a body.
use crate::{
    AnimationBlendGraph, AnimationBlendState, AnimationProperty, BlendClipState, Joint, Rig,
    RigClip,
};
use engine_core::{Component, EngineBuilder, EngineWorld, MAX_TICK, Transform};
use engine_model::{Diagnostic, ValidationContext};
use glam::{Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

#[path = "root_motion_full.rs"]
mod full;

fn identity_rotation() -> [f32; 4] {
    [0., 0., 0., 1.]
}
fn is_identity_rotation(q: &[f32; 4]) -> bool {
    *q == identity_rotation()
}

pub const ROOT_MOTION: &str = "engine.root_motion@1";
pub const ROOT_MOTION_STATE: &str = "engine.root_motion_state@1";
/// A sample may request at most one complete turn, including additive layers.
pub const MAX_ROOT_MOTION_YAW: f32 = std::f32::consts::TAU;
const MIN_TWIST_LENGTH_SQUARED: f32 = 1.0e-12;

fn is_false(value: &bool) -> bool {
    !*value
}
fn is_zero(value: &f32) -> bool {
    *value == 0.
}

#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootMotion {
    /// A direct-child Joint of this entity's Rig, addressed by stable entity UUID.
    pub source_joint: String,
    /// Extract authored X/Y/Z translation; yaw mode requires X/Z together.
    pub axes: [bool; 3],
    /// Extract parent-space Y twist relative to Joint.rest; default preserves
    /// the translation-only contract and serialized representation.
    #[serde(default, skip_serializing_if = "is_false")]
    pub yaw: bool,
    /// Full XYZ orientation intent; mutually exclusive with yaw.
    #[serde(default, skip_serializing_if = "is_false")]
    pub rotation: bool,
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
    #[serde(default, skip_serializing_if = "is_false")]
    pub yaw: bool,
    /// Full XYZ orientation intent; mutually exclusive with yaw.
    #[serde(default, skip_serializing_if = "is_false")]
    pub rotation: bool,
    /// Signed local-Y turn in radians, applied after translation in the old frame.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub delta_yaw: f32,
    #[serde(
        default = "identity_rotation",
        skip_serializing_if = "is_identity_rotation"
    )]
    pub delta_rotation: [f32; 4],
    pub previous_clips: BTreeMap<String, BlendClipState>,
}

fn convert_delta(world: &EngineWorld, id: &str, matrix: Mat4) -> Result<[f32; 3], String> {
    let (local_delta, _) = resolved_root_motion_pose_intent(world, id)?;
    let delta = matrix
        .transform_vector3(Vec3::from_array(local_delta))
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

/// Propose one nonphysical owner update, without writing or consuming anything.
/// Call after graph sampling in the fixed-tick schedule and checkpoint the game's
/// last-consumed tick. Translation uses the OLD owner frame; rotation follows it.
pub fn root_motion_parent_transform(
    world: &EngineWorld,
    id: &str,
    last_consumed_tick: Option<u64>,
) -> Result<Transform, String> {
    let output = world
        .get::<RootMotionState>(id)
        .ok_or("Missing root-motion output")?;
    validate_state(output)?;
    if output.sampled_tick != world.tick()
        || last_consumed_tick.is_some_and(|tick| tick >= world.tick())
    {
        return Err(
            "Root-motion consumption requires this tick's output and an older last-consumed tick"
                .into(),
        );
    }
    let mut result = world
        .get::<Transform>(id)
        .ok_or("Root-motion owner requires Transform")?
        .clone();
    // A turning frame has a single scale. Legacy translation conversion helpers
    // retain their more general nonuniform/sheared-vector behavior.
    if output.yaw || output.rotation {
        if result
            .scale
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.)
        {
            return Err("Rotational root-motion consumption requires positive owner scale".into());
        }
        uniform_frame(world.world_matrix(id)?)?;
        uniform_frame(Mat4::from_scale_rotation_translation(
            Vec3::from_array(result.scale),
            Quat::from_array(result.rotation),
            Vec3::ZERO,
        ))?;
    }
    let (local_delta, delta_rotation) = resolved_root_motion_pose_intent(world, id)?;
    if local_delta != [0.; 3] {
        let delta = root_motion_parent_delta(world, id)?;
        for (position, displacement) in result.translation.iter_mut().zip(delta) {
            *position += displacement;
        }
    }
    if delta_rotation != identity_rotation() {
        result.rotation = (Quat::from_array(result.rotation) * Quat::from_array(delta_rotation))
            .normalize()
            .to_array();
    }
    if result
        .translation
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 100_000.)
        || result.rotation.iter().any(|v| !v.is_finite())
    {
        return Err("Root-motion owner update exceeds finite transform bounds".into());
    }
    Ok(result)
}

pub(crate) fn uniform_frame(matrix: Mat4) -> Result<(), String> {
    let axes = [
        matrix.x_axis.truncate(),
        matrix.y_axis.truncate(),
        matrix.z_axis.truncate(),
    ];
    let lengths = axes.map(|axis| axis.length_squared());
    let maximum = lengths.into_iter().fold(0_f32, f32::max);
    if !matrix.is_finite()
        || matrix.determinant() <= 0.
        || maximum <= 0.
        || lengths
            .iter()
            .any(|length| (*length - maximum).abs() > maximum * 1.0e-5)
        || axes[0].dot(axes[1]).abs() > maximum * 1.0e-5
        || axes[0].dot(axes[2]).abs() > maximum * 1.0e-5
        || axes[1].dot(axes[2]).abs() > maximum * 1.0e-5
    {
        return Err("Rotational root-motion consumption requires positive uniform owner and composed scale without shear".into());
    }
    Ok(())
}

fn validate_definition(definition: &RootMotion) -> Result<(), String> {
    if !uuid::Uuid::parse_str(&definition.source_joint)
        .is_ok_and(|id| id.hyphenated().to_string() == definition.source_joint)
        || (!definition.axes.iter().any(|axis| *axis) && !definition.yaw && !definition.rotation)
    {
        return Err(
            "Root motion requires a canonical source joint UUID and translation axes, yaw or full rotation".into(),
        );
    }
    if definition.rotation
        && (definition.yaw || (definition.axes != [true; 3] && definition.axes != [false; 3]))
    {
        return Err(
            "Full root rotation requires yaw disabled and all translation axes together or all off"
                .into(),
        );
    }
    if definition.yaw && definition.axes[0] != definition.axes[2] {
        return Err(
            "Yaw root motion requires X/Z translation axes together, or both disabled".into(),
        );
    }
    Ok(())
}

pub(crate) fn validate_state(state: &RootMotionState) -> Result<(), String> {
    validate_definition(&RootMotion {
        source_joint: state.source_joint.clone(),
        axes: state.axes,
        yaw: state.yaw,
        rotation: state.rotation,
    })?;
    let q = normalized_rotation(state.delta_rotation)?;
    if (!state.rotation && state.delta_rotation != identity_rotation())
        || full::canonical(q).dot(q) < 0.
    {
        return Err("Root-motion rotation output must be canonical and enabled".into());
    }
    if state.sampled_tick > MAX_TICK
        || state.delta.iter().any(|value| !value.is_finite())
        || !state.delta_yaw.is_finite()
        || state.delta_yaw.abs() > MAX_ROOT_MOTION_YAW
        || (!state.yaw && state.delta_yaw != 0.)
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
            if !entity.components.contains_key(crate::ANIMATION_BLEND_GRAPH)
                && !entity.components.contains_key(crate::ANIMATION_CONTROLLER)
            {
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
            validate_yaw_source(&definition, &joint)?;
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
    builder.register_component::<RootMotion>(
        ROOT_MOTION,
        json!({
            "requires": [crate::RIG],
            "playback_authority": "AnimationBlendGraph or AnimationController",
            "entity_references": ["/source_joint"],
            "description": "Graph translation and optional parent-Y yaw or full XYZ quaternion intent. Selected source motion is stripped before IK; graph coefficients blend body-frame travel and shortest rotation increments. No automatic owner/body movement.",
            "fields": {
                "source_joint": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Direct-child Joint of this Rig"
                },
                "axes": {
                    "type": "boolean_array",
                    "length": 3,
                    "description": "Authored X/Y/Z axes. Yaw requires X/Z together or both off; at least one axis, yaw or full rotation required."
                },
                "rotation": {"type":"boolean","default":false,"description":"Full XYZ quaternion intent, exclusive with yaw; centered rest pivot, translation axes all or none. Shortest rotation-vector graph blending; no winding. Physics and planar warp bridges reject this mode."},
                "yaw": {
                    "type": "boolean",
                    "default": false,
                    "description": "Extract rest-relative parent-Y twist; source rest X/Z must be exactly zero. Shortest signed increments (-pi,pi], exact 180-degree tie positive. Squared twist length <=1e-12 is rejected. Output yaw bounded to one complete turn per tick."
                }
            },
            "control_policy": "Startup, seek, reset, explicit sample and pause emit zero; subsequent ordinary ticks integrate normally. Yaw strips the initial heading without applying it to the owner. Standalone Rig/AnimationMachine extraction is unsupported."
        }),
        validate_definition,
    )?;
    builder.register_component::<RootMotionState>(
        ROOT_MOTION_STATE,
        json!({
            "scope": "runtime",
            "requires": [ROOT_MOTION, crate::ANIMATION_BLEND_STATE],
            "description": "Checkpointed output. A consumer runs once after features.animation_blend, requires sampled_tick == context.tick, and owns applying delta. Reading does not consume; schedule multiple consumers deliberately.",
            "fields": {
                "delta": "Finite translation displacement [x,y,z], not velocity; with yaw, old-heading body frame",
                "delta_yaw": "Signed local-Y radians, zero unless yaw is enabled; maximum absolute value tau",
                "yaw": "Bound authored yaw flag",
                "rotation": "Bound full rotation flag",
                "delta_rotation": "Canonical unit quaternion; identity unless full rotation is enabled",
                "sampled_tick": {"type": "integer", "maximum": MAX_TICK},
                "advanced": "True only for one ordinary graph clock advance",
                "source_joint": "Bound source UUID; must equal authored definition",
                "axes": "Bound authored translation axes",
                "previous_clips": "Exactly one prior clock per graph leaf; used to reconstruct and validate delta"
            },
            "initialization": "Created alongside graph sampling. Existing graph state requires matching output; restore rejects missing, inconsistent or tampered output."
        }),
        validate_state,
    )?;
    builder.enable_runtime_component_validation::<RootMotion>(ROOT_MOTION, |_| true)?;
    builder.enable_runtime_component_hash::<RootMotion>(ROOT_MOTION)?;
    builder.enable_runtime_component_validation::<RootMotionState>(ROOT_MOTION_STATE, |s| {
        s.delta.iter().all(|&v| crate::wire_f32(v))
            && crate::wire_u64(s.sampled_tick)
            && crate::wire_f32(s.delta_yaw)
            && s.delta_rotation.iter().all(|&v| crate::wire_f32(v))
            && s.previous_clips.values().all(|c| crate::wire_u64(c.cycles))
    })?;
    builder.enable_runtime_component_hash::<RootMotionState>(ROOT_MOTION_STATE)?;
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<RootMotion>(ROOT_MOTION)?;
    registry.register_context_scene_validator("engine.root_motion.scene@1", validate_scene)?;
    registry.declare_builtin_scene_validator_watch(
        "engine.root_motion.scene@1",
        &[ROOT_MOTION, crate::JOINT],
        &[],
        false,
        true,
    )?;
    Ok(())
}

fn source<'a, W: crate::world_read::AnimWorldRead>(
    world: &'a W,
    id: &str,
    definition: &RootMotion,
) -> Result<&'a Joint, String> {
    validate_definition(definition)?;
    if crate::animation_controller::active_animation_graph_read(world, id).is_err()
        || world.get::<Rig>(id)?.is_none()
    {
        return Err("Root motion requires graph-owned Rig playback".into());
    }
    let joint = world
        .get::<Joint>(&definition.source_joint)?
        .ok_or("Root-motion source must have Joint")?;
    if joint.rig != id || world.parent(&definition.source_joint)? != Some(id) {
        return Err("Root-motion source must be a direct-child Joint of the same Rig".into());
    }
    validate_yaw_source(definition, joint)?;
    Ok(joint)
}

fn validate_yaw_source(definition: &RootMotion, joint: &Joint) -> Result<(), String> {
    if definition.rotation && joint.rest.translation != [0.; 3] {
        return Err("Full root rotation requires source rest translation exactly zero".into());
    }
    if definition.yaw && (joint.rest.translation[0] != 0. || joint.rest.translation[2] != 0.) {
        return Err("Yaw root motion requires source Joint.rest.translation X/Z exactly zero (centered locomotion pivot)".into());
    }
    Ok(())
}

fn rotation(clip: &RigClip, joint: &Joint, tick: u32) -> Result<[f32; 4], String> {
    let Some(track) = clip
        .tracks
        .iter()
        .find(|track| track.joint == joint.name && track.property == AnimationProperty::Rotation)
    else {
        return Ok(joint.rest.rotation);
    };
    crate::animation::sample_keyframes(AnimationProperty::Rotation, &track.keys, tick)
        .try_into()
        .map_err(|_| "Root-motion rotation track must have four channels".into())
}

fn normalized_rotation(value: [f32; 4]) -> Result<Quat, String> {
    let q = Quat::from_array(value);
    if !q.is_finite() || (q.length_squared() - 1.).abs() > 1.0e-4 {
        return Err("Yaw root motion requires a finite normalized rotation".into());
    }
    Ok(q.normalize())
}

/// Parent-Y twist of pose * inverse(rest). Left-removing this twist preserves
/// the rest orientation and residual swing, rather than zeroing Euler angles.
fn heading(value: [f32; 4], rest: [f32; 4]) -> Result<(Quat, f32), String> {
    let value = normalized_rotation(value)?;
    let rest = normalized_rotation(rest)?;
    if value == rest || value == -rest {
        return Ok((Quat::IDENTITY, 0.));
    }
    let relative = value * rest.conjugate();
    let length_squared = relative.y * relative.y + relative.w * relative.w;
    if !length_squared.is_finite() || length_squared <= MIN_TWIST_LENGTH_SQUARED {
        return Err("Yaw root motion has singular Y twist (squared twist length <= 1e-12)".into());
    }
    let mut twist = Quat::from_xyzw(0., relative.y, 0., relative.w).normalize();
    // Canonical sign makes antipodal input and the exact pi tie deterministic.
    if twist.w < 0. || (twist.w == 0. && twist.y < 0.) {
        twist = -twist;
    }
    let yaw = wrap_yaw(2. * Vec2::new(twist.w, twist.y).to_angle());
    Ok((twist, yaw))
}

fn wrap_yaw(value: f32) -> f32 {
    let pi = std::f32::consts::PI;
    if value <= -pi {
        value + std::f32::consts::TAU
    } else if value > pi {
        value - std::f32::consts::TAU
    } else if value == 0. {
        0.
    } else {
        value
    }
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
    definition: &RootMotion,
) -> Result<([f32; 3], f32), String> {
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
    let mut delta = if wrapped {
        // Integrate through the endpoint rather than subtracting the wrapped
        // pose: a locomotion clip must not jump backwards at its seam.
        let end = translation(clip, joint, clip.duration_ticks)?;
        let start = translation(clip, joint, 0)?;
        std::array::from_fn(|axis| (end[axis] - before[axis]) + (after[axis] - start[axis]))
    } else {
        std::array::from_fn(|axis| after[axis] - before[axis])
    };
    if !definition.yaw {
        return Ok((delta, 0.)); // Preserve legacy translation arithmetic exactly.
    }
    let (old_heading, old_yaw) = heading(
        rotation(clip, joint, previous.position_ticks)?,
        joint.rest.rotation,
    )?;
    let (_, new_yaw) = heading(
        rotation(clip, joint, current.position_ticks)?,
        joint.rest.rotation,
    )?;
    let yaw = if wrapped {
        let (_, end) = heading(
            rotation(clip, joint, clip.duration_ticks)?,
            joint.rest.rotation,
        )?;
        let (_, start) = heading(rotation(clip, joint, 0)?, joint.rest.rotation)?;
        wrap_yaw(end - old_yaw) + wrap_yaw(new_yaw - start)
    } else {
        wrap_yaw(new_yaw - old_yaw)
    };
    for (axis, value) in delta.iter_mut().enumerate() {
        if !definition.axes[axis] {
            *value = 0.;
        }
    }
    // Authored curved paths already contain heading. Convert travel to the old
    // body frame before the consumer applies its accumulated owner heading.
    // Otherwise a turn would rotate the same trajectory twice.
    if old_yaw != 0. && delta != [0.; 3] {
        delta = (old_heading.conjugate() * Vec3::from_array(delta)).to_array();
    }
    Ok((delta, yaw))
}

/// Compose every crossed per-tick delta in the interval's initial body frame.
/// Single-tick and legacy paths preserve their original arithmetic exactly.
fn leaf_interval(
    clip: &RigClip,
    joint: &Joint,
    previous: &BlendClipState,
    current: &BlendClipState,
    definition: &RootMotion,
) -> Result<([f32; 3], f32), String> {
    let steps = crate::animation_controller::interval_steps(clip, previous, current)?;
    if steps == 0 {
        return Ok(([0.; 3], 0.));
    }
    if steps == 1 {
        return leaf_delta(clip, joint, previous, current, definition);
    }
    let mut clock = previous.clone();
    let mut delta = Vec3::ZERO;
    let mut yaw = 0.;
    for _ in 0..steps {
        let next = crate::animation_controller::advance_leaf(&clock, clip)?;
        let (travel, turn) = leaf_delta(clip, joint, &clock, &next, definition)?;
        let mut travel = Vec3::from_array(travel);
        if yaw != 0. && travel != Vec3::ZERO {
            travel = Quat::from_rotation_y(yaw) * travel;
        }
        delta += travel;
        yaw += turn;
        clock = next;
    }
    if clock != *current {
        return Err("Root-motion interval ended at a different clock".into());
    }
    Ok((delta.to_array(), yaw))
}

fn displacement_pure(
    rig: &Rig,
    joint: &Joint,
    is_controller: bool,
    input: DisplacementInput<'_>,
) -> Result<([f32; 3], f32), String> {
    let DisplacementInput {
        graph,
        definition,
        state,
        previous,
        advanced,
    } = input;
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
        return Ok(([0.; 3], 0.));
    }
    let mut leaves = BTreeMap::new();
    let mut yaw_leaves = BTreeMap::new();
    for (node, clock) in &state.clips {
        let clip = rig
            .clips
            .get(&clock.clip)
            .ok_or("Root-motion clock has missing clip")?;
        let (delta, yaw) = if is_controller {
            leaf_interval(clip, joint, &previous[node], clock, definition)?
        } else {
            leaf_delta(clip, joint, &previous[node], clock, definition)?
        };
        leaves.insert(node.clone(), delta);
        if definition.yaw {
            yaw_leaves.insert(node.clone(), [yaw, 0., 0.]);
        }
    }
    let mut delta = crate::animation_blend::evaluate_displacement(
        graph,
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
    let yaw = if definition.yaw {
        crate::animation_blend::evaluate_displacement(
            graph,
            &state.sampled_parameters,
            &joint.name,
            &yaw_leaves,
        )?[0]
    } else {
        0.
    };
    if !yaw.is_finite() || yaw.abs() > MAX_ROOT_MOTION_YAW {
        return Err("Root-motion graph yaw exceeds one finite complete turn per tick".into());
    }
    Ok((delta, yaw))
}

#[derive(Clone, Copy)]
pub(super) struct DisplacementInput<'a> {
    pub(super) graph: &'a AnimationBlendGraph,
    pub(super) definition: &'a RootMotion,
    pub(super) state: &'a AnimationBlendState,
    pub(super) previous: &'a BTreeMap<String, BlendClipState>,
    pub(super) advanced: bool,
}

fn pose_displacement_pure(
    rig: &Rig,
    joint: &Joint,
    is_controller: bool,
    input: DisplacementInput<'_>,
) -> Result<([f32; 3], f32, [f32; 4]), String> {
    if input.definition.rotation {
        full::displacement_pure(rig, joint, is_controller, input)
    } else {
        let (delta, yaw) = displacement_pure(rig, joint, is_controller, input)?;
        Ok((delta, yaw, identity_rotation()))
    }
}

fn pose_displacement<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    input: DisplacementInput<'_>,
) -> Result<([f32; 3], f32, [f32; 4]), String> {
    let joint = source(world, id, input.definition)?;
    let rig = world.get::<Rig>(id)?.unwrap();
    let is_controller = crate::animation_controller::owns_read(world, id)?;
    pose_displacement_pure(rig, joint, is_controller, input)
}
/// Quaternion-valued intent for consumers that explicitly support all three axes.
/// Legacy planar warping remains available for yaw-mode rigs only.
pub fn resolved_root_motion_pose_intent(
    world: &EngineWorld,
    id: &str,
) -> Result<([f32; 3], [f32; 4]), String> {
    let raw = world
        .get::<RootMotionState>(id)
        .ok_or("Missing root-motion output")?;
    validate_state(raw)?;
    if raw.rotation {
        if world.get::<crate::MotionWarp>(id).is_some() {
            return Err("Planar motion warp cannot consume full root rotation".into());
        }
        Ok((raw.delta, raw.delta_rotation))
    } else {
        let (delta, yaw) = crate::resolved_root_motion_intent(world, id)?;
        Ok((
            delta,
            if yaw == 0. {
                identity_rotation()
            } else {
                Quat::from_rotation_y(yaw).to_array()
            },
        ))
    }
}

/// Keep the selected visual channels in place. Used by playback and restore
/// validation so root-motion extraction never weakens exact joint-pose checks.
pub(crate) fn strip_pose<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<(), String> {
    let Some(definition) = world.get::<RootMotion>(id)? else {
        return Ok(());
    };
    let joint = source(world, id, definition)?;
    strip_pose_for_joint(definition, joint, poses)
}

/// Resolve and validate the root-motion source joint for `id`.
pub(crate) fn resolve_source<'w, W: crate::world_read::AnimWorldRead>(
    world: &'w W,
    id: &str,
    definition: &RootMotion,
) -> Result<&'w Joint, String> {
    source(world, id, definition)
}

/// Strip extracted root-motion channels directly on a flat [`crate::rig::SoaPoseBuffer`]
/// using pre-resolved `(definition, joint)` with zero world lookups or map allocations.
pub(crate) fn strip_pose_soa_for_joint(
    definition: &RootMotion,
    joint: &Joint,
    joints: &[crate::rig::DenseJoint],
    poses: &mut crate::rig::SoaPoseBuffer,
) -> Result<(), String> {
    let idx = joints
        .binary_search_by(|j| j.name.as_ref().cmp(joint.name.as_str()))
        .map_err(|_| "Root-motion source is absent from sampled pose")?;
    let mut t = poses.to_transform(idx);
    strip_pose_transform(definition, joint, &mut t)?;
    poses.translations[idx] = Vec3::from_array(t.translation);
    poses.rotations[idx] = Quat::from_array(t.rotation);
    poses.scales[idx] = Vec3::from_array(t.scale);
    Ok(())
}

/// Pure, thread-safe root-motion preparation operating directly on a flat [`crate::rig::SoaPoseBuffer`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_sample_soa_pure(
    rig: &Rig,
    graph: &AnimationBlendGraph,
    definition: &RootMotion,
    joint: &Joint,
    state: &AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
    tick: u64,
    is_controller: bool,
    joints: &[crate::rig::DenseJoint],
    poses: &mut crate::rig::SoaPoseBuffer,
) -> Result<RootMotionState, String> {
    let clocks = previous_clips.unwrap_or(&state.clips);
    let (delta, delta_yaw, delta_rotation) = pose_displacement_pure(
        rig,
        joint,
        is_controller,
        DisplacementInput {
            graph,
            definition,
            state,
            previous: clocks,
            advanced: previous_clips.is_some(),
        },
    )?;
    let output = RootMotionState {
        delta,
        delta_yaw,
        delta_rotation,
        rotation: definition.rotation,
        sampled_tick: tick,
        advanced: previous_clips.is_some(),
        source_joint: definition.source_joint.clone(),
        axes: definition.axes,
        yaw: definition.yaw,
        previous_clips: clocks.clone(),
    };
    validate_state(&output)?;
    strip_pose_soa_for_joint(definition, joint, joints, poses)?;
    Ok(output)
}

/// Keep the selected visual channels in place directly on a flat [`crate::rig::SoaPoseBuffer`].
pub(crate) fn strip_pose_soa<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    joints: &[crate::rig::DenseJoint],
    poses: &mut crate::rig::SoaPoseBuffer,
) -> Result<(), String> {
    let Some(definition) = world.get::<RootMotion>(id)? else {
        return Ok(());
    };
    let joint = source(world, id, definition)?;
    strip_pose_soa_for_joint(definition, joint, joints, poses)
}

fn strip_pose_transform(
    definition: &RootMotion,
    joint: &Joint,
    pose: &mut Transform,
) -> Result<(), String> {
    for axis in 0..3 {
        if definition.axes[axis] {
            pose.translation[axis] = joint.rest.translation[axis];
        }
    }
    if definition.rotation {
        pose.rotation = joint.rest.rotation;
    }
    if definition.yaw {
        let (twist, yaw) = heading(pose.rotation, joint.rest.rotation)?;
        let value = normalized_rotation(pose.rotation)?;
        let rest = normalized_rotation(joint.rest.rotation)?;
        let relative = value * rest.conjugate();
        if value == rest || value == -rest || (relative.x == 0. && relative.z == 0.) {
            // Pure heading contains no residual swing. Keep the authored rest
            // bits, including at antipodal identity and loop endpoints.
            pose.rotation = joint.rest.rotation;
        } else if yaw != 0. {
            pose.rotation = (twist.conjugate() * normalized_rotation(pose.rotation)?)
                .normalize()
                .to_array();
        }
    }
    Ok(())
}

fn strip_pose_for_joint(
    definition: &RootMotion,
    joint: &Joint,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<(), String> {
    let pose = poses
        .get_mut(&joint.name)
        .ok_or("Root-motion source is absent from sampled pose")?;
    strip_pose_transform(definition, joint, pose)
}

/// Prepare without mutating the world; graph sampling commits both components
/// only after all poses, clocks and derived output have passed validation.
pub(crate) fn prepare_sample<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    state: &AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<Option<RootMotionState>, String> {
    let Some(definition) = world.get::<RootMotion>(id)? else {
        return Ok(None);
    };
    let graph = crate::animation_controller::active_animation_graph_read(world, id)?;
    let joint = source(world, id, definition)?;
    let output = make_output(world, id, graph, definition, state, previous_clips)?;
    strip_pose_for_joint(definition, joint, poses)?;
    Ok(Some(output))
}

pub(crate) fn prepare_sample_for_graph<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    graph: &AnimationBlendGraph,
    state: &AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
    poses: &mut BTreeMap<String, Transform>,
) -> Result<Option<RootMotionState>, String> {
    let Some(definition) = world.get::<RootMotion>(id)? else {
        return Ok(None);
    };
    let joint = source(world, id, definition)?;
    let output = make_output(world, id, graph, definition, state, previous_clips)?;
    strip_pose_for_joint(definition, joint, poses)?;
    Ok(Some(output))
}

fn make_output<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    graph: &AnimationBlendGraph,
    definition: &RootMotion,
    state: &AnimationBlendState,
    previous_clips: Option<&BTreeMap<String, BlendClipState>>,
) -> Result<RootMotionState, String> {
    let clocks = previous_clips.unwrap_or(&state.clips);
    let (delta, delta_yaw, delta_rotation) = pose_displacement(
        world,
        id,
        DisplacementInput {
            graph,
            definition,
            state,
            previous: clocks,
            advanced: previous_clips.is_some(),
        },
    )?;
    let output = RootMotionState {
        delta,
        delta_yaw,
        delta_rotation,
        rotation: definition.rotation,
        sampled_tick: world.tick(),
        advanced: previous_clips.is_some(),
        source_joint: definition.source_joint.clone(),
        axes: definition.axes,
        yaw: definition.yaw,
        previous_clips: clocks.clone(),
    };
    validate_state(&output)?;
    Ok(output)
}

pub(crate) fn prepare_clear_output<W: crate::world_read::AnimWorldRead>(
    world: &W,
    id: &str,
    state: &AnimationBlendState,
    graph_override: Option<&AnimationBlendGraph>,
) -> Result<Option<RootMotionState>, String> {
    let Some(definition) = world.get::<RootMotion>(id)? else {
        return Ok(None);
    };
    let graph = match graph_override {
        Some(graph) => graph,
        None => crate::animation_controller::active_animation_graph_read(world, id)?,
    };
    Ok(Some(make_output(
        world, id, graph, definition, state, None,
    )?))
}

pub(crate) fn clear_output(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let Some(definition) = world.get::<RootMotion>(id) else {
        return Ok(());
    };
    let state = world
        .get::<AnimationBlendState>(id)
        .ok_or("Root motion requires initialized graph state")?;
    let output = make_output(
        world,
        id,
        crate::active_animation_graph(world, id)?,
        definition,
        state,
        None,
    )?;
    world.insert(id, output)
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<RootMotionState>() && !world.has_component_type::<RootMotion>() {
        return Ok(());
    }
    if world.has_component_type::<RootMotionState>() {
        for (view, _) in world.iter_views_with::<RootMotionState>() {
            if view.get::<RootMotion>().is_none() {
                return Err("Root-motion output has no authored definition".into());
            }
        }
    }
    if world.has_component_type::<RootMotion>() {
        for (view, definition) in world.iter_views_with::<RootMotion>() {
            let id = view.id();
            source(world, id, definition)?;
            let Some(state) = view.get::<AnimationBlendState>() else {
                if view.get::<RootMotionState>().is_some() {
                    return Err("Root-motion output has no graph state".into());
                }
                continue; // A late-spawned graph may await its first sample.
            };
            let output = view
                .get::<RootMotionState>()
                .ok_or("Initialized root-motion graph has no output")?;
            validate_state(output)?;
            if output.source_joint != definition.source_joint
                || output.axes != definition.axes
                || output.yaw != definition.yaw
                || output.rotation != definition.rotation
                || output.sampled_tick > world.tick()
                || output.sampled_tick < state.sampled_tick
                || (output.advanced && output.sampled_tick != state.sampled_tick)
            {
                return Err(
                    "Root-motion output binding or sample tick disagrees with graph state".into(),
                );
            }
            if output.advanced
                && let Some(controller) = view.get::<crate::AnimationControllerState>()
                && output.previous_clips != controller.previous_clips
            {
                return Err("Root-motion interval differs from controller clocks".into());
            }
            let expected = pose_displacement(
                world,
                id,
                DisplacementInput {
                    graph: crate::active_animation_graph(world, id)?,
                    definition,
                    state,
                    previous: &output.previous_clips,
                    advanced: output.advanced,
                },
            )?;
            if (output.delta, output.delta_yaw, output.delta_rotation) != expected {
                return Err(
                    "Root-motion delta disagrees with checkpointed clocks and sampled parameters"
                        .into(),
                );
            }
        }
    }
    Ok(())
}
