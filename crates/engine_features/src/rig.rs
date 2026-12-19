//! Deterministic hierarchy rigs. Joints drive ordinary local transforms; this is
//! shared timeline playback for rigid parts and skin joints; import and vertex
//! deformation remain separate authoring and rendering responsibilities.
use crate::behavior_animation::{
    self, AnimationOccurrence, AnimationOccurrenceKind, AnimationProducer,
};
use crate::{AnimationMarker, AnimationProperty, Keyframe};
use bevy_ecs::prelude::Component;
use engine_core::{EngineBuilder, EngineWorld, TickContext, Transform};
use engine_model::{Diagnostic, ValidationContext};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const RIG: &str = "engine.rig@1";
pub const JOINT: &str = "engine.joint@1";
pub const RIG_STATE: &str = "engine.rig_state@1";
const MAX_JOINTS: usize = 128;
pub const MAX_RIG_KEYS: usize = 128 * 1024;

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    pub clips: BTreeMap<String, RigClip>,
    #[serde(default)]
    pub autoplay: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RigClip {
    pub duration_ticks: u32,
    #[serde(default)]
    pub looped: bool,
    pub tracks: Vec<JointTrack>,
    #[serde(default)]
    pub markers: Vec<AnimationMarker>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointTrack {
    pub joint: String,
    pub property: AnimationProperty,
    pub keys: Vec<Keyframe>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Joint {
    pub rig: String,
    pub name: String,
    pub rest: Transform,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RigState {
    pub clip: Option<String>,
    pub playing: bool,
    pub position_ticks: u32,
    pub cycles: u64,
    pub blend: Option<RigBlend>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RigBlend {
    pub duration_ticks: u32,
    pub elapsed_ticks: u32,
    pub from_pose: BTreeMap<String, Transform>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 96 && !name.chars().any(char::is_control)
}
pub(crate) fn validate_pose(pose: &Transform) -> Result<(), String> {
    if pose
        .translation
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 100000.)
        || pose
            .scale
            .iter()
            .any(|v| !v.is_finite() || !(0.001..=1000.).contains(v))
        || pose.rotation.iter().any(|v| !v.is_finite())
        || (pose.rotation.iter().map(|v| v * v).sum::<f32>() - 1.).abs() > 0.0001
    {
        return Err(
            "Rig poses require bounded translation, positive scale and a normalized quaternion"
                .into(),
        );
    }
    Ok(())
}
pub fn validate_rig(rig: &Rig) -> Result<(), String> {
    if rig.clips.is_empty() || rig.clips.len() > 32 {
        return Err("A rig requires 1..32 named clips".into());
    }
    let mut total_keys = 0;
    for (name, clip) in &rig.clips {
        if !valid_name(name) || clip.tracks.len() > MAX_JOINTS * 3 {
            return Err("Invalid rig clip name or track count".into());
        }
        crate::animation::validate_markers(&clip.markers, clip.duration_ticks)?;
        let mut targets = BTreeSet::new();
        // The existing animation validator owns keyframe/marker bounds and interpolation types.
        // Validate each track separately because different joints may share a property.
        if clip.tracks.is_empty() {
            return Err("Rig clips require at least one joint track".into());
        }
        for track in &clip.tracks {
            if !valid_name(&track.joint)
                || !matches!(
                    track.property,
                    AnimationProperty::Translation
                        | AnimationProperty::Rotation
                        | AnimationProperty::Scale
                )
                || !targets.insert((&track.joint, track.property))
            {
                return Err(
                    "Rig tracks require unique joint/property targets and transform properties"
                        .into(),
                );
            }
            total_keys += track.keys.len();
            if total_keys > MAX_RIG_KEYS {
                return Err("Rig exceeds 131072 authored keyframes; the scene's 8 MiB input limit also applies".into());
            }
            crate::animation::validate_track_keys(
                track.property,
                &track.keys,
                clip.duration_ticks,
            )?;
        }
    }
    if rig
        .autoplay
        .as_ref()
        .is_some_and(|name| !rig.clips.contains_key(name))
    {
        return Err("Autoplay must name an existing rig clip".into());
    }
    Ok(())
}
pub fn validate_joint(joint: &Joint) -> Result<(), String> {
    if uuid::Uuid::parse_str(&joint.rig).is_err() || !valid_name(&joint.name) {
        return Err("A joint requires a rig UUID and a bounded name".into());
    }
    validate_pose(&joint.rest)
}
pub fn validate_rig_state(state: &RigState) -> Result<(), String> {
    if state.clip.as_ref().is_some_and(|name| !valid_name(name))
        || state.position_ticks > 216000
        || state.cycles > engine_core::MAX_TICK
        || (state.clip.is_none()
            && (state.playing
                || state.position_ticks != 0
                || state.cycles != 0
                || state.blend.is_some()))
    {
        return Err("Invalid rig playback state".into());
    }
    if let Some(blend) = &state.blend {
        if blend.duration_ticks == 0
            || blend.duration_ticks > 3600
            || blend.elapsed_ticks >= blend.duration_ticks
            || blend.from_pose.is_empty()
            || blend.from_pose.len() > MAX_JOINTS
        {
            return Err("A rig crossfade requires 1..3600 ticks and a bounded source pose".into());
        }
        for (name, pose) in &blend.from_pose {
            if !valid_name(name) {
                return Err("Invalid blend joint name".into());
            }
            validate_pose(pose)?;
        }
    }
    Ok(())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<Rig>(RIG, json!({
        "requires": ["engine.transform3d@1"],
        "description": "Engine-native skeletal timeline: named descendant joints animate local transforms and may drive rigid parts or engine.skin palettes. GLB import prepares these same tracks through project character operations. Graph-owned rigs may opt into translation root motion through engine.root_motion@1; standalone playback has no root-motion extraction; engine.two_bone_ik@1 may modify either playback path. Untracked channels use joint rest poses. At most 32 rigs per scene, 128 joints per rig.",
        "fields": {
            "autoplay": {"type":"string_or_null","default":null},
            "clips": {
                "type":"object","min_length":1,"max_length":32,
                "values": {
                    "duration_ticks":{"type":"integer","minimum":1,"maximum":216000},
                    "looped":{"type":"boolean","default":false},
                    "tracks":{"type":"array","max_length":384,"items":{
                        "joint":"registered joint name",
                        "property":{"enum":["translation","rotation","scale"]},
                        "keys":"Strictly ascending ticks from zero through duration; transform values follow engine.animation@1 bounds. At most 131072 keys per rig; the scene 8 MiB input limit also applies."
                    }},
                    "markers":{"type":"array","max_length":128,"items":{"tick":"0..duration_ticks","name":"1..96 characters"}}
                }
            }
        }
    }), validate_rig)?;
    builder.enable_runtime_component_validation::<Rig>(RIG, runtime_eligible)?;
    // Stream every key into the replay digest without allocating its JSON tree.
    builder.enable_runtime_component_hash::<Rig>(RIG)?;
    builder.register_component::<Joint>(JOINT, json!({
        "requires":["engine.transform3d@1"],
        "entity_references":["/rig"],
        "description":"Unique joint name within its rig; must descend from the rig entity. Joint transforms have animation authority, so self-animation and physics components are rejected on joints.",
        "fields": {
            "rig":{"type":"string","format":"uuid"},
            "name":{"type":"string","min_length":1,"max_length":96},
            "rest":{"type":"engine.transform3d@1"}
        }
    }), validate_joint)?;
    builder.register_component::<RigState>(RIG_STATE, json!({
        "scope":"runtime","requires":[RIG],
        "description":"Checkpointed playback. Crossfades capture current local pose, including interrupted blends; incoming clip advances while blending. Pausing freezes both timelines. Same-clip play is a no-op; restart is explicit.",
        "initialization":"Missing state is initialized from autoplay during startup, the next rig update or a control command. Existing state is preserved.",
        "fields": {
            "clip":{"type":"string_or_null"},
            "playing":{"type":"boolean"},
            "position_ticks":{"type":"integer","minimum":0,"maximum":216000},
            "cycles":{"type":"integer","minimum":0,"maximum":engine_core::MAX_TICK},
            "blend":{"type":"object_or_null","fields":{
                "duration_ticks":{"type":"integer","minimum":1,"maximum":3600},
                "elapsed_ticks":"integer smaller than duration_ticks",
                "from_pose":"Object mapping every joint name to its captured local Transform"
            }}
        }
    }), validate_rig_state)?;
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<Rig>(RIG)?;
    registry.cache_component_decode::<Joint>(JOINT)?;
    registry.register_context_scene_validator("engine.rig.scene@1", validate_scene)?;
    Ok(())
}

// All timeline indices use u32. Only the keyframe scalars can fail the
// JSON number roundtrip. Leave those cases to the original wire diagnostics.
fn runtime_eligible(rig: &Rig) -> bool {
    let Rig { clips, autoplay: _ } = rig;
    clips.values().all(|clip| {
        let RigClip {
            duration_ticks: _,
            looped: _,
            tracks,
            markers: _,
        } = clip;
        tracks.iter().all(|track| {
            let JointTrack {
                joint: _,
                property: _,
                keys,
            } = track;
            keys.iter().all(|Keyframe { tick: _, value }| {
                // 2^53 is exactly representable as f32. The strict comparison
                // excludes it, larger magnitudes, infinities and NaNs.
                value.iter().all(|v| v.abs() < 9_007_199_254_740_992.0_f32)
            })
        })
    })
}

// The authored path shares the validation context's single decode. Never
// clone thousands of keys just to give both paths the same ownership type.
pub(crate) enum ValidationRig<'a> {
    Live(&'a Rig),
    Decoded(std::rc::Rc<Rig>),
}

impl std::ops::Deref for ValidationRig<'_> {
    type Target = Rig;

    fn deref(&self) -> &Rig {
        match self {
            Self::Live(rig) => rig,
            Self::Decoded(rig) => rig,
        }
    }
}

pub(crate) fn validation_rig<'a>(
    context: &'a ValidationContext<'_>,
    id: &str,
) -> Result<Option<ValidationRig<'a>>, String> {
    if let Some(rig) = context.runtime_component::<Rig>(id, RIG) {
        return Ok(Some(ValidationRig::Live(rig)));
    }
    Ok(context.decode::<Rig>(id, RIG)?.map(ValidationRig::Decoded))
}

#[test]
fn runtime_validation_checks_every_rig_key_scalar() {
    let rig = |last| Rig {
        autoplay: None,
        clips: BTreeMap::from([(
            "idle".into(),
            RigClip {
                duration_ticks: 2,
                looped: false,
                markers: vec![],
                tracks: vec![JointTrack {
                    joint: "root".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: vec![0.; 3],
                        },
                        Keyframe {
                            tick: 1,
                            value: vec![0., 0., last],
                        },
                    ],
                }],
            },
        )]),
    };
    assert!(runtime_eligible(&rig(1.)));
    let limit = 9_007_199_254_740_992.0_f32;
    assert!(runtime_eligible(&rig(limit.next_down())));
    for scalar in [f32::NAN, f32::INFINITY, f32::MAX, -f32::MAX, limit, -limit] {
        assert!(!runtime_eligible(&rig(scalar)));
    }
}

fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let scene = context.scene();
    let mut errors = Vec::new();
    let rigs: BTreeMap<_, _> = scene
        .entities
        .keys()
        .filter_map(|id| validation_rig(context, id).ok().flatten().map(|r| (id, r)))
        .collect();
    if rigs.len() > 32 {
        errors.push(Diagnostic::new(
            "rig_capacity",
            "/entities",
            "At most 32 rigs per scene",
        ));
    }
    let mut joint_names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (id, entity) in &scene.entities {
        let Some(joint) = context.decode::<Joint>(id, JOINT).ok().flatten() else {
            continue;
        };
        let path = format!("/entities/{id}/components/{JOINT}");
        let names = joint_names.entry(joint.rig.clone()).or_default();
        if !names.insert(joint.name.clone()) || names.len() > MAX_JOINTS {
            errors.push(Diagnostic::new(
                "rig_joint_identity",
                &path,
                "Joint names must be unique; at most 128 joints per rig",
            ));
        }
        let mut parent = entity.parent.as_ref();
        let mut seen = BTreeSet::new();
        let mut descendant = false;
        while let Some(p) = parent {
            if !seen.insert(p) {
                break;
            }
            if p == &joint.rig {
                descendant = true;
                break;
            }
            parent = scene.entities.get(p).and_then(|e| e.parent.as_ref());
        }
        if !rigs.contains_key(&joint.rig) || !descendant {
            errors.push(Diagnostic::new(
                "rig_hierarchy",
                &path,
                "Joint must descend from its existing rig entity",
            ));
        }
        if [
            crate::ANIMATION,
            "engine.rigid_body@1",
            "engine.collider@1",
            "engine.body@1",
        ]
        .iter()
        .any(|name| entity.components.contains_key(*name))
        {
            errors.push(Diagnostic::new(
                "rig_authority",
                &path,
                "Joint transforms cannot also have self-animation or physics authority",
            ));
        }
    }
    for (id, rig) in rigs {
        let names = joint_names.get(id.as_str());
        for clip in rig.clips.values() {
            for track in &clip.tracks {
                if !names.is_some_and(|names| names.contains(&track.joint)) {
                    errors.push(Diagnostic::new(
                        "rig_track_target",
                        format!("/entities/{id}/components/{RIG}"),
                        format!("Missing joint {}", track.joint),
                    ));
                }
            }
        }
    }
    errors
}
pub(crate) type RigJoints = BTreeMap<String, (String, Transform)>;

pub(crate) fn joints(world: &EngineWorld, rig_id: &str) -> RigJoints {
    world
        .iter::<Joint>()
        .filter(|&(_, joint)| joint.rig == rig_id)
        .map(|(id, joint)| (joint.name.clone(), (id.to_owned(), joint.rest.clone())))
        .collect()
}
pub(crate) fn joints_by_rig(world: &EngineWorld) -> BTreeMap<String, RigJoints> {
    let mut by_rig: BTreeMap<String, RigJoints> = BTreeMap::new();
    for (id, joint) in world.iter::<Joint>() {
        by_rig
            .entry(joint.rig.clone())
            .or_default()
            .insert(joint.name.clone(), (id.to_owned(), joint.rest.clone()));
    }
    by_rig
}
fn ensure_state(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    if world.get::<RigState>(id).is_none() {
        let joints = joints(world, id);
        ensure_state_with_joints(world, id, &joints)?;
    }
    Ok(())
}
fn ensure_state_with_joints(
    world: &mut EngineWorld,
    id: &str,
    joints: &RigJoints,
) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    if world.get::<RigState>(id).is_none() {
        let rig = world.get::<Rig>(id).ok_or("Entity has no rig")?;
        let state = RigState {
            clip: rig.autoplay.clone(),
            playing: rig.autoplay.is_some(),
            ..Default::default()
        };
        sample_rig_state_with_joints(world, id, state, joints, false)?;
    }
    Ok(())
}
pub(crate) fn blend_pose(from: &Transform, to: &Transform, amount: f32) -> Transform {
    if amount == 0. {
        return from.clone();
    }
    if amount == 1. {
        return to.clone();
    }
    let a = Quat::from_array(from.rotation);
    let mut b = Quat::from_array(to.rotation);
    if a.dot(b) < 0. {
        b = -b;
    }
    Transform {
        translation: Vec3::from_array(from.translation)
            .lerp(Vec3::from_array(to.translation), amount)
            .to_array(),
        rotation: (a + (b - a) * amount).normalize().to_array(),
        scale: Vec3::from_array(from.scale)
            .lerp(Vec3::from_array(to.scale), amount)
            .to_array(),
    }
}
/// Apply clip track samples directly into a contiguous pose slice indexed by
/// sorted `joint_names` (matching `RigJoints` canonical order). Caller must
/// initialize `dst` with each joint's authored rest pose before calling.
pub(crate) fn apply_clip_tracks_into_slice(
    joint_names: &[&str],
    dst: &mut [Transform],
    clip: &RigClip,
    tick: u32,
) -> Result<(), String> {
    debug_assert_eq!(joint_names.len(), dst.len());
    for track in &clip.tracks {
        let idx = joint_names
            .binary_search(&track.joint.as_str())
            .map_err(|_| "Rig track names a missing joint")?;
        let pose = &mut dst[idx];
        let value = crate::animation::sample_keyframes(track.property, &track.keys, tick);
        match track.property {
            AnimationProperty::Translation => pose.translation = value.try_into().unwrap(),
            AnimationProperty::Rotation => pose.rotation = value.try_into().unwrap(),
            AnimationProperty::Scale => pose.scale = value.try_into().unwrap(),
            _ => return Err("Rig clips only animate transforms".into()),
        }
    }
    Ok(())
}
/// Shared clip sampler for legacy playback and blend graphs. Missing tracks use
/// the same authored rest pose; no controller writes or clock advances happen here.
#[cfg(test)]
pub(crate) fn sample_clip_poses_into(
    poses: &mut BTreeMap<String, Transform>,
    clip: &RigClip,
    tick: u32,
) -> Result<(), String> {
    for track in &clip.tracks {
        let pose = poses
            .get_mut(&track.joint)
            .ok_or("Rig track names a missing joint")?;
        let value = crate::animation::sample_keyframes(track.property, &track.keys, tick);
        match track.property {
            AnimationProperty::Translation => pose.translation = value.try_into().unwrap(),
            AnimationProperty::Rotation => pose.rotation = value.try_into().unwrap(),
            AnimationProperty::Scale => pose.scale = value.try_into().unwrap(),
            _ => return Err("Rig clips only animate transforms".into()),
        }
    }
    Ok(())
}
#[cfg(test)]
pub(crate) fn sample_clip_poses_from_joints(
    joints: &RigJoints,
    clip: &RigClip,
    tick: u32,
) -> Result<BTreeMap<String, Transform>, String> {
    let mut poses: BTreeMap<String, Transform> = joints
        .iter()
        .map(|(name, (_, rest))| (name.clone(), rest.clone()))
        .collect();
    sample_clip_poses_into(&mut poses, clip, tick)?;
    Ok(poses)
}
/// Reusable scratch buffer for contiguous per-rig pose sampling without intermediate
/// `BTreeMap<String, Transform>` or joint-name `String` allocations.
#[derive(Default)]
struct RigPoseScratch {
    poses: Vec<Transform>,
}

fn base_poses_into_vec(
    rig: &Rig,
    state: &RigState,
    joints: &RigJoints,
    out: &mut Vec<Transform>,
    rig_validated: bool,
) -> Result<(), String> {
    if !rig_validated {
        validate_rig(rig)?;
    }
    validate_rig_state(state)?;
    out.clear();
    out.reserve(joints.len());
    let mut joint_names: Vec<&str> = Vec::with_capacity(joints.len());
    for (name, (_, rest)) in joints {
        validate_pose(rest)?;
        joint_names.push(name.as_str());
        out.push(rest.clone());
    }
    if let Some(name) = &state.clip {
        let clip = rig
            .clips
            .get(name)
            .ok_or("Rig state names an unknown clip")?;
        if state.position_ticks > clip.duration_ticks {
            return Err("Rig state exceeds clip duration".into());
        }
        apply_clip_tracks_into_slice(&joint_names, out, clip, state.position_ticks)?;
    }
    if let Some(blend) = &state.blend {
        if joint_names.len() != blend.from_pose.len()
            || !joint_names
                .iter()
                .copied()
                .eq(blend.from_pose.keys().map(String::as_str))
        {
            return Err("Crossfade source must contain every rig joint exactly".into());
        }
        let amount = blend.elapsed_ticks as f32 / blend.duration_ticks as f32;
        for (pose, from) in out.iter_mut().zip(blend.from_pose.values()) {
            *pose = blend_pose(from, pose, amount);
        }
    }
    Ok(())
}
/// Reconstruct the unmodified animation pose, including an interrupted crossfade.
/// IK sampling, validation and crossfade capture all share this immutable path.
pub(crate) fn base_poses(
    world: &EngineWorld,
    id: &str,
) -> Result<BTreeMap<String, Transform>, String> {
    let state = world
        .get::<RigState>(id)
        .ok_or("Rig state has not been initialized")?;
    let joints = joints(world, id);
    base_poses_for_state(world, id, state, &joints, false)
}
fn base_poses_for_state(
    world: &EngineWorld,
    id: &str,
    state: &RigState,
    joints: &RigJoints,
    rig_validated: bool,
) -> Result<BTreeMap<String, Transform>, String> {
    let rig = world.get::<Rig>(id).ok_or("Entity has no rig")?;
    base_poses_from_rig(rig, state, joints, rig_validated)
}
fn base_poses_from_rig(
    rig: &Rig,
    state: &RigState,
    joints: &RigJoints,
    rig_validated: bool,
) -> Result<BTreeMap<String, Transform>, String> {
    let mut poses = Vec::with_capacity(joints.len());
    base_poses_into_vec(rig, state, joints, &mut poses, rig_validated)?;
    Ok(joints
        .keys()
        .zip(poses)
        .map(|(name, pose)| (name.clone(), pose))
        .collect())
}
/// Evaluate base animation and IK without advancing time. Untracked channels use rest.
pub fn sample_rig(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let state = world
        .get::<RigState>(id)
        .ok_or("Rig state has not been initialized")?
        .clone();
    sample_rig_state(world, id, state)
}
/// Prepare candidate playback and modifier outputs before changing any of them.
/// This also makes failed play/restart/seek requests leave the prior sample intact.
fn sample_rig_state(world: &mut EngineWorld, id: &str, state: RigState) -> Result<(), String> {
    let joints = joints(world, id);
    sample_rig_state_with_joints(world, id, state, &joints, false)
}
fn sample_rig_state_with_joints(
    world: &mut EngineWorld,
    id: &str,
    state: RigState,
    joints: &RigJoints,
    rig_validated: bool,
) -> Result<(), String> {
    let mut scratch = RigPoseScratch::default();
    sample_rig_state_with_scratch(world, id, state, joints, rig_validated, &mut scratch)
}
fn sample_rig_state_with_scratch(
    world: &mut EngineWorld,
    id: &str,
    state: RigState,
    joints: &RigJoints,
    rig_validated: bool,
    scratch: &mut RigPoseScratch,
) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    let rig = world.get::<Rig>(id).ok_or("Entity has no rig")?;
    base_poses_into_vec(rig, &state, joints, &mut scratch.poses, rig_validated)?;
    commit_rig_state_with_slice(world, id, state, &scratch.poses, joints)
}
fn commit_rig_state_with_slice(
    world: &mut EngineWorld,
    id: &str,
    state: RigState,
    poses: &[Transform],
    joints: &RigJoints,
) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    if crate::ik::owns_rig(world, id) {
        let pose_map: BTreeMap<String, Transform> = joints
            .keys()
            .zip(poses.iter().cloned())
            .map(|(name, pose)| (name.clone(), pose))
            .collect();
        return commit_rig_state_with_poses(world, id, state, pose_map, joints);
    }
    for (entity_id, _) in joints.values() {
        if world.get::<Transform>(entity_id).is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    if let Some(current) = world.get_mut::<RigState>(id) {
        *current = state;
    } else {
        world.insert(id, state)?;
    }
    for ((entity_id, _), pose) in joints.values().zip(poses.iter()) {
        *world.get_mut::<Transform>(entity_id).unwrap() = pose.clone();
    }
    Ok(())
}
fn commit_rig_state_with_poses(
    world: &mut EngineWorld,
    id: &str,
    state: RigState,
    mut poses: BTreeMap<String, Transform>,
    joints: &RigJoints,
) -> Result<(), String> {
    if world.get::<crate::AnimationBlendGraph>(id).is_some()
        || crate::animation_controller::owns(world, id)
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    let modifiers = crate::ik::prepare_sample(world, id, &mut poses)?;
    for name in poses.keys() {
        if world.get::<Transform>(&joints[name].0).is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    if let Some(current) = world.get_mut::<RigState>(id) {
        *current = state;
    } else {
        world.insert(id, state)?;
    }
    modifiers.commit(world)?;
    for (name, pose) in poses {
        *world.get_mut::<Transform>(&joints[&name].0).unwrap() = pose;
    }
    Ok(())
}
/// Choose a clip. Repeated requests for the current clip preserve progress and
/// finished state; use restart_rig to explicitly restart a one-shot clip.
pub fn play_rig(
    world: &mut EngineWorld,
    id: &str,
    clip: &str,
    fade_ticks: u32,
) -> Result<(), String> {
    start(world, id, clip, fade_ticks, false)
}
pub fn restart_rig(
    world: &mut EngineWorld,
    id: &str,
    clip: &str,
    fade_ticks: u32,
) -> Result<(), String> {
    start(world, id, clip, fade_ticks, true)
}
fn start(
    world: &mut EngineWorld,
    id: &str,
    clip: &str,
    fade_ticks: u32,
    restart: bool,
) -> Result<(), String> {
    if fade_ticks > 3600 {
        return Err("Crossfade exceeds 3600 ticks".into());
    }
    if !world
        .get::<Rig>(id)
        .ok_or("Entity has no rig")?
        .clips
        .contains_key(clip)
    {
        return Err("Unknown rig clip".into());
    }
    ensure_state(world, id)?;
    if !restart && world.get::<RigState>(id).unwrap().clip.as_deref() == Some(clip) {
        return Ok(());
    }
    let blend = if fade_ticks == 0 {
        None
    } else {
        // Modifiers must not be baked into a crossfade and then applied again.
        let from_pose = if crate::ik::owns_rig(world, id) {
            base_poses(world, id)?
        } else {
            joints(world, id)
                .into_iter()
                .map(|(name, (id, _))| {
                    world
                        .get::<Transform>(&id)
                        .cloned()
                        .map(|pose| (name, pose))
                        .ok_or("Missing joint transform".to_owned())
                })
                .collect::<Result<_, _>>()?
        };
        Some(RigBlend {
            duration_ticks: fade_ticks,
            elapsed_ticks: 0,
            from_pose,
        })
    };
    sample_rig_state(
        world,
        id,
        RigState {
            clip: Some(clip.into()),
            playing: true,
            position_ticks: 0,
            cycles: 0,
            blend,
        },
    )
}
pub fn pause_rig(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    world.get_mut::<RigState>(id).unwrap().playing = false;
    Ok(())
}
pub fn resume_rig(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let state = world.get_mut::<RigState>(id).unwrap();
    if state.clip.is_some() {
        state.playing = true;
    }
    Ok(())
}
pub fn seek_rig(world: &mut EngineWorld, id: &str, tick: u32) -> Result<(), String> {
    ensure_state(world, id)?;
    let name = world
        .get::<RigState>(id)
        .unwrap()
        .clip
        .as_ref()
        .ok_or("Rig has no selected clip")?;
    let clip = world
        .get::<Rig>(id)
        .unwrap()
        .clips
        .get(name)
        .ok_or("Rig state names an unknown clip")?;
    if tick > clip.duration_ticks {
        return Err("Seek is outside the selected clip".into());
    }
    let mut state = world.get::<RigState>(id).unwrap().clone();
    state.position_ticks = tick;
    state.blend = None;
    sample_rig_state(world, id, state)
}
/// Admit one standalone rig without advancing time or replacing an existing sample.
/// Physics bridges may call this before their bodies are initialized; ordinary rigs
/// remain admitted by FeaturesPlugin after grounding has sampled its targets.
pub fn initialize_rig(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    behavior_animation::ensure_stream(world, id, AnimationProducer::Rig)
}
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<Rig>() {
        return Ok(());
    }
    for id in world.query::<Rig>() {
        if world.get::<crate::AnimationBlendGraph>(&id).is_some()
            || crate::animation_controller::owns(world, &id)
        {
            continue;
        }
        initialize_rig(world, &id)?;
    }
    Ok(())
}
const PARALLEL_RIG_THRESHOLD: usize = 8;

struct PendingRigEvents {
    id: String,
    markers: Vec<String>,
    looped: bool,
    finished: bool,
    clip_name: Option<String>,
}

struct PendingRigStep {
    state: RigState,
    events: PendingRigEvents,
}

fn prepare_rig_step(
    world: &mut EngineWorld,
    id: &str,
    rig_joints: &RigJoints,
) -> Result<Option<PendingRigStep>, String> {
    ensure_state_with_joints(world, id, rig_joints)?;
    behavior_animation::begin_frame(world, id, AnimationProducer::Rig)?;
    {
        let state = world.get::<RigState>(id).unwrap();
        // Mutable game-system edits must fail before bounded clock arithmetic,
        // including while paused; do not accidentally heal invalid fade state.
        validate_rig_state(state)?;
        validate_rig(world.get::<Rig>(id).ok_or("Rig state requires Rig")?)?;
        if !state.playing || !world.is_entity_active(id) {
            return Ok(None);
        }
    }
    let mut state = world.get::<RigState>(id).unwrap().clone();
    let rig = world.get::<Rig>(id).unwrap();
    let clip = rig
        .clips
        .get(state.clip.as_ref().ok_or("Playing rig has no clip")?)
        .ok_or("Unknown rig clip")?;
    // Do not wrap or clamp a malformed live clock into a valid one.
    if state.position_ticks > clip.duration_ticks {
        return Err("Rig state exceeds clip duration".into());
    }
    let previous = state.position_ticks;
    let next = previous.saturating_add(1);
    let looped = clip.looped && next >= clip.duration_ticks;
    if looped {
        state.position_ticks = 0;
        state.cycles = state
            .cycles
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Rig cycle limit")?;
    } else {
        state.position_ticks = next.min(clip.duration_ticks);
    }
    if let Some(blend) = &mut state.blend {
        blend.elapsed_ticks += 1;
        if blend.elapsed_ticks >= blend.duration_ticks {
            state.blend = None;
        }
    }
    // A short one-shot may reach its endpoint before a long crossfade completes.
    // Hold the destination endpoint until the fade finishes, then stop.
    if !clip.looped && state.position_ticks == clip.duration_ticks && state.blend.is_none() {
        state.playing = false;
    }
    let markers: Vec<_> = clip
        .markers
        .iter()
        .filter(|marker| {
            (marker.tick > previous && marker.tick <= next.min(clip.duration_ticks))
                || (looped && marker.tick == 0)
        })
        .map(|marker| marker.name.clone())
        .collect();
    let finished = !state.playing;
    let needs_clip_name = !markers.is_empty() || looped || finished;
    let clip_name = needs_clip_name.then(|| state.clip.clone()).flatten();
    Ok(Some(PendingRigStep {
        state,
        events: PendingRigEvents {
            id: id.to_owned(),
            markers,
            looped,
            finished,
            clip_name,
        },
    }))
}

fn finish_rig_events(world: &mut EngineWorld, events: PendingRigEvents) -> Result<(), String> {
    let PendingRigEvents {
        id,
        markers,
        looped,
        finished,
        clip_name,
    } = events;
    let deactivated = !finished && !world.is_entity_active(&id);
    let clip_name = if deactivated && clip_name.is_none() {
        world.get::<RigState>(&id).and_then(|s| s.clip.clone())
    } else {
        clip_name
    };
    for marker in markers {
        behavior_animation::record(
            world,
            &id,
            AnimationProducer::Rig,
            AnimationOccurrence {
                clip: clip_name.clone().unwrap(),
                kind: AnimationOccurrenceKind::Marker,
                marker: Some(marker.clone()),
            },
        )?;
        world.emit("rig.marker", &id, None, &marker);
    }
    if looped {
        behavior_animation::record(
            world,
            &id,
            AnimationProducer::Rig,
            AnimationOccurrence {
                clip: clip_name.clone().unwrap(),
                kind: AnimationOccurrenceKind::Looped,
                marker: None,
            },
        )?;
        world.emit("rig.looped", &id, None, clip_name.as_deref().unwrap());
    }
    if finished || deactivated {
        behavior_animation::record(
            world,
            &id,
            AnimationProducer::Rig,
            AnimationOccurrence {
                clip: clip_name.clone().unwrap(),
                kind: AnimationOccurrenceKind::Finished,
                marker: None,
            },
        )?;
        world.emit("rig.finished", &id, None, clip_name.as_deref().unwrap());
    }
    Ok(())
}

pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    update_with_mode(world, true)
}

fn update_with_mode(world: &mut EngineWorld, parallel: bool) -> Result<(), String> {
    if !world.has_component_type::<Rig>() {
        return Ok(());
    }
    let has_blend = world.has_component_type::<crate::AnimationBlendGraph>();
    let has_controller = world.has_component_type::<crate::AnimationController>();
    let rig_ids: Vec<String> = world
        .iter_views_with::<Rig>()
        .filter_map(|(view, _)| {
            let id = view.id();
            if (has_blend && view.get::<crate::AnimationBlendGraph>().is_some())
                || (has_controller && view.get::<crate::AnimationController>().is_some())
            {
                None
            } else {
                Some(id.to_owned())
            }
        })
        .collect();
    if rig_ids.is_empty() {
        return Ok(());
    }
    let by_rig = joints_by_rig(world);
    let empty_joints = RigJoints::new();
    let use_parallel =
        parallel && rig_ids.len() >= PARALLEL_RIG_THRESHOLD && crate::parallel::worker_count() > 1;
    if !use_parallel {
        let mut scratch = RigPoseScratch::default();
        for id in rig_ids {
            let rig_joints = by_rig.get(&id).unwrap_or(&empty_joints);
            let Some(step) = prepare_rig_step(world, &id, rig_joints)? else {
                continue;
            };
            sample_rig_state_with_scratch(world, &id, step.state, rig_joints, true, &mut scratch)?;
            finish_rig_events(world, step.events)?;
        }
        return Ok(());
    }

    // Phase 1: sequential validation, initialization, and clock/marker advancement in UUID order.
    let mut pending = Vec::with_capacity(rig_ids.len());
    for id in rig_ids {
        let rig_joints = by_rig.get(&id).unwrap_or(&empty_joints);
        if let Some(step) = prepare_rig_step(world, &id, rig_joints)? {
            pending.push(step);
        }
    }
    if pending.is_empty() {
        return Ok(());
    }
    if pending.len() < PARALLEL_RIG_THRESHOLD {
        let mut scratch = RigPoseScratch::default();
        for step in pending {
            let rig_joints = by_rig.get(&step.events.id).unwrap_or(&empty_joints);
            sample_rig_state_with_scratch(
                world,
                &step.events.id,
                step.state,
                rig_joints,
                true,
                &mut scratch,
            )?;
            finish_rig_events(world, step.events)?;
        }
        return Ok(());
    }

    // Phase 2: evaluate independent rig base poses concurrently into disjoint output slices.
    let mut evaluated: Vec<Option<Vec<Transform>>> = vec![None; pending.len()];
    {
        let mut inputs = Vec::with_capacity(pending.len());
        for step in &pending {
            let rig = world
                .get::<Rig>(&step.events.id)
                .ok_or("Entity has no rig")?;
            let rig_joints = by_rig.get(&step.events.id).unwrap_or(&empty_joints);
            inputs.push((rig, rig_joints));
        }
        crate::parallel::try_for_each_chunk_mut(&mut evaluated, 2, |start, out_chunk| {
            for (offset, slot) in out_chunk.iter_mut().enumerate() {
                let idx = start + offset;
                let (rig, rig_joints) = inputs[idx];
                let mut poses = Vec::with_capacity(rig_joints.len());
                base_poses_into_vec(rig, &pending[idx].state, rig_joints, &mut poses, true)?;
                *slot = Some(poses);
            }
            Ok::<(), String>(())
        })?;
    }

    // Phase 3: sequential IK modifiers, world writes, and event emission in ascending UUID order.
    for (step, poses_opt) in pending.into_iter().zip(evaluated) {
        let rig_joints = by_rig.get(&step.events.id).unwrap_or(&empty_joints);
        let poses = poses_opt.expect("evaluated rig poses");
        commit_rig_state_with_slice(world, &step.events.id, step.state, &poses, rig_joints)?;
        finish_rig_events(world, step.events)?;
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<Rig>() {
        return Ok(());
    }
    let mut by_rig: Option<BTreeMap<String, RigJoints>> = None;
    let empty_joints = RigJoints::new();
    for (id, rig) in world.iter::<Rig>() {
        let Some(state) = world.get::<RigState>(id) else {
            continue;
        };
        if let Some(name) = &state.clip {
            let clip = rig
                .clips
                .get(name)
                .ok_or("Restored rig names an unknown clip")?;
            if state.position_ticks > clip.duration_ticks {
                return Err("Restored rig position exceeds clip duration".into());
            }
        }
        let needs_ik = crate::ik::owns_rig(world, id);
        if state.blend.is_some() || needs_ik {
            let rig_joints = by_rig
                .get_or_insert_with(|| joints_by_rig(world))
                .get(id)
                .unwrap_or(&empty_joints);
            if let Some(blend) = &state.blend
                && rig_joints.keys().ne(blend.from_pose.keys())
            {
                return Err(
                    "Restored crossfade must include exactly this rig's joint names".into(),
                );
            }
            if needs_ik {
                let mut poses = base_poses_for_state(world, id, state, rig_joints, false)?;
                crate::ik::validate_sample(world, id, &mut poses)?;
                for (name, pose) in poses {
                    if world.get::<Transform>(&rig_joints[&name].0) != Some(&pose) {
                        return Err(
                            "Rig joint pose disagrees with base animation plus sampled IK".into(),
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crossfade_endpoints_are_exact_and_antipodal_quaternions_take_short_arc() {
        let near_unit = std::f32::consts::FRAC_1_SQRT_2 * (1. - f32::EPSILON);
        let from = Transform {
            rotation: [0., near_unit, 0., near_unit],
            ..Default::default()
        };
        let to = Transform {
            translation: [2., 4., 6.],
            rotation: from.rotation.map(|v| -v),
            scale: [2.; 3],
        };
        assert_eq!(blend_pose(&from, &to, 0.), from);
        assert_eq!(blend_pose(&from, &to, 1.), to);
        let middle = blend_pose(&from, &to, 0.5);
        assert_eq!(middle.translation, [1., 2., 3.]);
        assert_eq!(middle.scale, [1.5; 3]);
        assert!(Quat::from_array(middle.rotation).dot(Quat::from_array(from.rotation)) > 0.9999);
        validate_pose(&middle).unwrap();
    }

    #[test]
    fn parallel_multi_rig_evaluation_matches_sequential_bit_exact() {
        let make_clips = || {
            let mut clips = BTreeMap::new();
            clips.insert(
                "walk".into(),
                RigClip {
                    duration_ticks: 10,
                    looped: true,
                    tracks: vec![
                        JointTrack {
                            joint: "root".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 0.0, 0.0],
                                },
                                Keyframe {
                                    tick: 5,
                                    value: vec![1.5, 0.25, -0.5],
                                },
                                Keyframe {
                                    tick: 10,
                                    value: vec![0.0, 0.0, 0.0],
                                },
                            ],
                        },
                        JointTrack {
                            joint: "arm".into(),
                            property: AnimationProperty::Rotation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 0.0, 0.0, 1.0],
                                },
                                Keyframe {
                                    tick: 10,
                                    value: vec![
                                        0.0,
                                        std::f32::consts::FRAC_1_SQRT_2,
                                        0.0,
                                        std::f32::consts::FRAC_1_SQRT_2,
                                    ],
                                },
                            ],
                        },
                    ],
                    markers: vec![AnimationMarker {
                        tick: 5,
                        name: "step".into(),
                    }],
                },
            );
            clips.insert(
                "attack".into(),
                RigClip {
                    duration_ticks: 6,
                    looped: false,
                    tracks: vec![JointTrack {
                        joint: "arm".into(),
                        property: AnimationProperty::Scale,
                        keys: vec![
                            Keyframe {
                                tick: 0,
                                value: vec![1.0, 1.0, 1.0],
                            },
                            Keyframe {
                                tick: 6,
                                value: vec![1.25, 1.25, 1.25],
                            },
                        ],
                    }],
                    markers: vec![AnimationMarker {
                        tick: 3,
                        name: "hit".into(),
                    }],
                },
            );
            clips
        };

        type PoseBits = ([u32; 3], [u32; 4], [u32; 3]);
        type TickSnapshot = (Vec<RigState>, Vec<PoseBits>, usize);
        let run_mode = |parallel: bool| -> Vec<TickSnapshot> {
            let clips = make_clips();
            let mut entities = BTreeMap::new();
            let mut rig_ids = Vec::new();
            let mut joint_ids = Vec::new();
            for i in 0..12_u32 {
                let rig_id = format!("00000000-0000-4000-8000-00000000{:04x}", i + 1);
                let root_joint_id = format!("00000000-0000-4000-8000-00000100{:04x}", i + 1);
                let arm_joint_id = format!("00000000-0000-4000-8000-00000200{:04x}", i + 1);
                let rig = Rig {
                    autoplay: if i == 11 {
                        None
                    } else if i % 3 == 0 {
                        Some("attack".into())
                    } else {
                        Some("walk".into())
                    },
                    clips: clips.clone(),
                };
                entities.insert(
                    rig_id.clone(),
                    engine_model::EntityDef {
                        label: format!("rig_{i}"),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (RIG.into(), serde_json::to_value(rig).unwrap()),
                        ]),
                    },
                );
                let root_joint = Joint {
                    rig: rig_id.clone(),
                    name: "root".into(),
                    rest: Transform {
                        translation: [i as f32 * 0.1, 0.0, 0.0],
                        ..Default::default()
                    },
                };
                entities.insert(
                    root_joint_id.clone(),
                    engine_model::EntityDef {
                        label: format!("root_{i}"),
                        parent: Some(rig_id.clone()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (JOINT.into(), serde_json::to_value(root_joint).unwrap()),
                        ]),
                    },
                );
                let arm_joint = Joint {
                    rig: rig_id.clone(),
                    name: "arm".into(),
                    rest: Transform::default(),
                };
                entities.insert(
                    arm_joint_id.clone(),
                    engine_model::EntityDef {
                        label: format!("arm_{i}"),
                        parent: Some(rig_id.clone()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (JOINT.into(), serde_json::to_value(arm_joint).unwrap()),
                        ]),
                    },
                );
                rig_ids.push(rig_id);
                joint_ids.push(root_joint_id);
                joint_ids.push(arm_joint_id);
            }

            let mut builder = EngineBuilder::new();
            builder.add_plugin(crate::FeaturesPlugin).unwrap();
            let engine = builder
                .build(
                    engine_model::Scene {
                        schema_version: 1,
                        id: "11000000-0000-4000-8000-000000000001".into(),
                        label: "parallel rig parity".into(),
                        entities,
                    },
                    1,
                )
                .unwrap();

            let mut snapshots = Vec::new();
            let _ = engine
                .edited_candidate(|world| {
                    for rig_id in &rig_ids {
                        initialize_rig(world, rig_id)?;
                    }
                    play_rig(world, &rig_ids[1], "attack", 4)?;
                    play_rig(world, &rig_ids[4], "attack", 3)?;

                    for _ in 0..16 {
                        update_with_mode(world, parallel)?;
                        let states: Vec<RigState> = rig_ids
                            .iter()
                            .map(|id| world.get::<RigState>(id).unwrap().clone())
                            .collect();
                        let transforms = joint_ids
                            .iter()
                            .map(|jid| {
                                let t = world.get::<Transform>(jid).unwrap();
                                (
                                    t.translation.map(f32::to_bits),
                                    t.rotation.map(f32::to_bits),
                                    t.scale.map(f32::to_bits),
                                )
                            })
                            .collect();
                        let event_count = world.events().len();
                        snapshots.push((states, transforms, event_count));
                    }
                    Ok(())
                })
                .unwrap();
            snapshots
        };

        let seq = run_mode(false);
        let par = run_mode(true);
        assert_eq!(seq.len(), par.len());
        for (tick, (s, p)) in seq.iter().zip(par.iter()).enumerate() {
            assert_eq!(s, p, "rig parallel parity mismatch on tick {tick}");
        }
    }
}
