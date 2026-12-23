//! Deterministic hierarchy rigs. Joints drive ordinary local transforms; this is
//! shared timeline playback for rigid parts and skin joints; import and vertex
//! deformation remain separate authoring and rendering responsibilities.
use crate::behavior_animation::{
    self, AnimationOccurrence, AnimationOccurrenceKind, AnimationProducer,
};
use crate::{AnimationMarker, AnimationProperty, Keyframe};
use bevy_ecs::prelude::Component;
use engine_core::{EngineBuilder, EngineWorld, EntityHandle, TickContext, Transform};
use engine_model::{Diagnostic, ValidationContext};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const RIG: &str = "engine.rig@1";
pub const JOINT: &str = "engine.joint@1";
pub const RIG_STATE: &str = "engine.rig_state@1";
pub const RIG_CLIPS_FORMAT: &str = "engine-rig-clips";
pub const RIG_CLIPS_VERSION: u32 = 1;
pub const MAX_RIG_CLIPS_ASSET_BYTES: usize = 16 * 1024 * 1024;
const MAX_JOINTS: usize = 128;
pub const MAX_RIG_KEYS: usize = 128 * 1024;

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clips: BTreeMap<String, RigClip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clips_asset: Option<String>,
    #[serde(default)]
    pub autoplay: Option<String>,
}
/// External content-addressed clip bank for `engine.rig@1` (`clips_asset`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RigClipsAsset {
    pub format: String,
    pub version: u32,
    pub clips: BTreeMap<String, RigClip>,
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

#[inline]
fn valid_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 96 {
        return false;
    }
    if name.is_ascii() {
        name.bytes().all(|b| b >= 0x20 && b != 0x7f)
    } else {
        !name.chars().any(char::is_control)
    }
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
const SAFE_WIRE_F32_LIMIT: f32 = 9_007_199_254_740_992.0_f32;
const SAFE_WIRE_U64_LIMIT: u64 = 9_007_199_254_740_991;
const MAX_DENSE_RIG_JOINTS_CAP: usize = 32 * MAX_JOINTS;

std::thread_local! {
    static RIG_VALIDATE_TRACK_INDICES: std::cell::RefCell<Vec<usize>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static DENSE_RIG_TABLE_CACHE: std::cell::RefCell<DenseRigTable> =
        std::cell::RefCell::new(DenseRigTable::default());
    static RIG_UPDATE_SCRATCH: std::cell::RefCell<RigUpdateScratch> =
        std::cell::RefCell::new(RigUpdateScratch::default());
}

#[inline]
fn transform_runtime_eligible(t: &Transform) -> bool {
    t.translation
        .iter()
        .chain(&t.rotation)
        .chain(&t.scale)
        .all(|v| v.abs() < SAFE_WIRE_F32_LIMIT)
}

fn joint_runtime_eligible(joint: &Joint) -> bool {
    transform_runtime_eligible(&joint.rest)
}

fn rig_state_runtime_eligible(state: &RigState) -> bool {
    state.cycles <= SAFE_WIRE_U64_LIMIT
        && state
            .blend
            .as_ref()
            .is_none_or(|blend| blend.from_pose.values().all(transform_runtime_eligible))
}

pub fn validate_rig_clips(clips: &BTreeMap<String, RigClip>) -> Result<(), String> {
    if clips.is_empty() || clips.len() > 32 {
        return Err("A rig requires 1..32 named clips".into());
    }
    let mut total_keys = 0;
    let mut indices = RIG_VALIDATE_TRACK_INDICES.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    });
    let result = (|| {
        for (name, clip) in clips {
            if !valid_name(name) || clip.tracks.len() > MAX_JOINTS * 3 {
                return Err("Invalid rig clip name or track count".into());
            }
            crate::animation::validate_markers(&clip.markers, clip.duration_ticks)?;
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
            if clip.tracks.len() > 1 {
                indices.clear();
                indices.extend(0..clip.tracks.len());
                indices.sort_unstable_by(|&a, &b| {
                    let ta = &clip.tracks[a];
                    let tb = &clip.tracks[b];
                    ta.joint
                        .as_str()
                        .cmp(tb.joint.as_str())
                        .then_with(|| ta.property.cmp(&tb.property))
                });
                if indices.windows(2).any(|w| {
                    let ta = &clip.tracks[w[0]];
                    let tb = &clip.tracks[w[1]];
                    ta.joint == tb.joint && ta.property == tb.property
                }) {
                    return Err(
                        "Rig tracks require unique joint/property targets and transform properties"
                            .into(),
                    );
                }
            }
        }
        Ok(())
    })();
    indices.clear();
    if indices.capacity() > MAX_JOINTS * 3 {
        indices.shrink_to(MAX_JOINTS * 3);
    }
    RIG_VALIDATE_TRACK_INDICES.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = indices;
        }
    });
    result
}

pub fn parse_rig_clips_asset(bytes: &[u8]) -> Result<RigClipsAsset, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let value = engine_model::parse_unique_json(text, MAX_RIG_CLIPS_ASSET_BYTES)?;
    let asset: RigClipsAsset = serde_json::from_value(value).map_err(|e| e.to_string())?;
    if asset.format != RIG_CLIPS_FORMAT || asset.version != RIG_CLIPS_VERSION {
        return Err("Rig clips asset requires format engine-rig-clips v1".into());
    }
    validate_rig_clips(&asset.clips)?;
    Ok(asset)
}

/// Whether this rig references an external `clips_asset` whose clips have not
/// yet been hydrated into `rig.clips`.
pub fn rig_has_unhydrated_clips(rig: &Rig) -> bool {
    rig.clips.is_empty() && rig.clips_asset.is_some()
}

/// True when the raw scene JSON explicitly authored `"clips": {}`.
/// Externalized scenes omit `"clips"` altogether; an explicit empty object is
/// always invalid so overlays/edits clearing clips are diagnosed immediately.
pub(crate) fn rig_raw_clips_explicitly_empty(context: &ValidationContext<'_>, id: &str) -> bool {
    context
        .scene()
        .entities
        .get(id)
        .and_then(|e| e.components.get(RIG))
        .and_then(serde_json::Value::as_object)
        .and_then(|rig| rig.get("clips"))
        .and_then(serde_json::Value::as_object)
        .is_some_and(serde_json::Map::is_empty)
}

/// Populate `clips` on every `engine.rig@1` component in `scene` that specifies
/// `clips_asset` without inline `clips`. Verifies SHA-256 content identity and
/// validates every clip bank; preserves `clips_asset` for asset dependency tracking.
pub fn hydrate_scene_rig_clips<E: std::fmt::Display>(
    scene: &mut engine_model::Scene,
    mut load_asset: impl FnMut(&str) -> Result<Vec<u8>, E>,
) -> Result<bool, String> {
    use sha2::{Digest, Sha256};
    let mut cache: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    let mut hydrated = false;
    for (entity_id, entity) in &mut scene.entities {
        let Some(rig_value) = entity.components.get_mut(RIG) else {
            continue;
        };
        let Some(obj) = rig_value.as_object_mut() else {
            continue;
        };
        if obj.get("clips").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(asset_id) = obj
            .get("clips_asset")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        if !engine_model::is_lowercase_sha256(&asset_id) {
            return Err(format!(
                "Entity {entity_id} has invalid engine.rig@1 clips_asset ID"
            ));
        }
        let clips_json = if let Some(cached) = cache.get(&asset_id) {
            cached.clone()
        } else {
            let bytes = load_asset(&asset_id).map_err(|e| {
                format!("Failed to load rig clips asset {asset_id} for {entity_id}: {e}")
            })?;
            let actual = format!("{:x}", Sha256::digest(&bytes));
            if actual != asset_id {
                return Err(format!(
                    "Rig clips asset {asset_id} content hash mismatch (got {actual})"
                ));
            }
            let asset = parse_rig_clips_asset(&bytes)?;
            let value = serde_json::to_value(&asset.clips).map_err(|e| e.to_string())?;
            cache.insert(asset_id, value.clone());
            value
        };
        obj.insert("clips".into(), clips_json);
        hydrated = true;
    }
    Ok(hydrated)
}

pub fn validate_rig(rig: &Rig) -> Result<(), String> {
    if let Some(asset_id) = &rig.clips_asset
        && !engine_model::is_lowercase_sha256(asset_id)
    {
        return Err("Rig clips_asset must be a 64-character lowercase SHA256 content ID".into());
    }
    if rig.clips.is_empty() {
        if rig.clips_asset.is_none() {
            return Err("A rig requires 1..32 named clips".into());
        }
        if rig.autoplay.as_ref().is_some_and(|name| !valid_name(name)) {
            return Err("Autoplay must name a valid rig clip".into());
        }
        return Ok(());
    }
    validate_rig_clips(&rig.clips)?;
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
            "clips_asset": {"type":"string_or_null","format":"sha256","default":null,"description":"Optional content-addressed engine-rig-clips v1 asset SHA-256 hydrated into clips before runtime playback."},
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
    builder.register_component_asset_references(
        RIG,
        vec![engine_model::AssetReferenceDeclaration::new(
            engine_model::AssetKind::RigClips,
            [engine_model::AssetPathSegment::optional_field(
                "clips_asset",
            )],
        )],
    )?;
    builder
        .model_registry_mut()
        .replace_live_component_validator::<Rig>(
            RIG,
            validate_live_rig,
            Some(validate_live_rig_assets),
        )?;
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
    builder.enable_runtime_component_validation::<Joint>(JOINT, joint_runtime_eligible)?;
    builder.enable_runtime_component_hash::<Joint>(JOINT)?;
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
    builder
        .enable_runtime_component_validation::<RigState>(RIG_STATE, rig_state_runtime_eligible)?;
    builder.enable_runtime_component_hash::<RigState>(RIG_STATE)?;
    let registry = builder.model_registry_mut();
    registry.cache_component_decode::<Rig>(RIG)?;
    registry.cache_component_decode::<Joint>(JOINT)?;
    registry.register_context_scene_validator("engine.rig.scene@1", validate_scene)?;
    Ok(())
}

fn validate_live_rig(rig: &Rig, path: &str) -> Option<Vec<Diagnostic>> {
    Some(
        validate_rig(rig)
            .err()
            .map(|error| vec![Diagnostic::new("invalid_component", path, error)])
            .unwrap_or_default(),
    )
}

fn validate_live_rig_assets(
    rig: &Rig,
    visits: &mut usize,
    references: &mut usize,
) -> Result<(), Diagnostic> {
    engine_model::validate_optional_field_asset_ref(
        "/clips_asset",
        rig.clips_asset.as_deref(),
        visits,
        references,
    )
}

// All timeline indices use u32. Only the keyframe scalars can fail the
// JSON number roundtrip. Leave those cases to the original wire diagnostics.
fn runtime_eligible(rig: &Rig) -> bool {
    let Rig {
        clips,
        clips_asset: _,
        autoplay: _,
    } = rig;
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
        clips_asset: None,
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

pub(crate) enum ValidationJoint<'a> {
    Live(&'a Joint),
    Decoded(std::rc::Rc<Joint>),
}

impl std::ops::Deref for ValidationJoint<'_> {
    type Target = Joint;

    fn deref(&self) -> &Joint {
        match self {
            Self::Live(joint) => joint,
            Self::Decoded(joint) => joint,
        }
    }
}

pub(crate) fn validation_joint<'a>(
    context: &'a ValidationContext<'_>,
    id: &str,
) -> Result<Option<ValidationJoint<'a>>, String> {
    if let Some(joint) = context.runtime_component::<Joint>(id, JOINT) {
        return Ok(Some(ValidationJoint::Live(joint)));
    }
    Ok(context
        .decode::<Joint>(id, JOINT)?
        .map(ValidationJoint::Decoded))
}

fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let scene = context.scene();
    let mut errors = Vec::new();
    let rigs: BTreeMap<&str, ValidationRig<'_>> = scene
        .entities
        .keys()
        .filter_map(|id| {
            validation_rig(context, id)
                .ok()
                .flatten()
                .map(|r| (id.as_str(), r))
        })
        .collect();
    if rigs.len() > 32 {
        errors.push(Diagnostic::new(
            "rig_capacity",
            "/entities",
            "At most 32 rigs per scene",
        ));
    }
    let decoded_joints: Vec<(&str, &engine_model::EntityDef, ValidationJoint<'_>)> = scene
        .entities
        .iter()
        .filter_map(|(id, entity)| {
            validation_joint(context, id)
                .ok()
                .flatten()
                .map(|joint| (id.as_str(), entity, joint))
        })
        .collect();
    let mut joint_names: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (id, entity, joint) in &decoded_joints {
        let names = joint_names.entry(joint.rig.as_str()).or_default();
        if !names.insert(joint.name.as_str()) || names.len() > MAX_JOINTS {
            errors.push(Diagnostic::new(
                "rig_joint_identity",
                format!("/entities/{id}/components/{JOINT}"),
                "Joint names must be unique; at most 128 joints per rig",
            ));
        }
        let mut parent = entity.parent.as_deref();
        let mut seen = BTreeSet::new();
        let mut descendant = false;
        while let Some(p) = parent {
            if !seen.insert(p) {
                break;
            }
            if p == joint.rig.as_str() {
                descendant = true;
                break;
            }
            parent = scene.entities.get(p).and_then(|e| e.parent.as_deref());
        }
        if !rigs.contains_key(joint.rig.as_str()) || !descendant {
            errors.push(Diagnostic::new(
                "rig_hierarchy",
                format!("/entities/{id}/components/{JOINT}"),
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
                format!("/entities/{id}/components/{JOINT}"),
                "Joint transforms cannot also have self-animation or physics authority",
            ));
        }
    }
    for (id, rig) in rigs {
        if rig.clips.is_empty() && rig_raw_clips_explicitly_empty(context, id) {
            errors.push(Diagnostic::new(
                "rig_clips_empty",
                format!("/entities/{id}/components/{RIG}"),
                "A rig requires 1..32 named clips",
            ));
        }
        let names = joint_names.get(id);
        for clip in rig.clips.values() {
            for track in &clip.tracks {
                if !names.is_some_and(|names| names.contains(track.joint.as_str())) {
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
    joints_read(world, rig_id).unwrap_or_default()
}
pub(crate) fn joints_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
    rig_id: &str,
) -> Result<RigJoints, String> {
    let mut out = RigJoints::new();
    if world.has_component_type::<Joint>() {
        world.for_each::<Joint>(|id, joint| {
            if joint.rig == rig_id {
                out.insert(joint.name.clone(), (id.to_owned(), joint.rest.clone()));
            }
        })?;
    }
    Ok(out)
}
/// Compact per-joint entry inside a cached [`DenseRigTable`].
#[derive(Clone)]
pub(crate) struct DenseJoint {
    pub(crate) handle: EntityHandle,
    /// Dense parent joint index (`u16`) within the same rig if parent is also a joint of this rig.
    #[allow(dead_code)]
    pub(crate) parent_joint: Option<u16>,
    /// Parent entity handle in `EngineWorld` (for O(1) structural cache validation).
    parent_handle: Option<EntityHandle>,
    pub(crate) rest: Transform,
    pub(crate) name: Box<str>,
    pub(crate) entity_id: Box<str>,
}

/// Pre-resolved clip track binding mapping `clip.tracks[i]` directly to a dense `u16` joint index.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BoundTrack {
    pub(crate) joint_idx: u16,
    pub(crate) property: AnimationProperty,
}

#[derive(Clone)]
pub(crate) struct DenseClipBinding {
    pub(crate) name: Box<str>,
    pub(crate) tracks: Vec<BoundTrack>,
}

pub(crate) struct DenseRig {
    handle: Option<EntityHandle>,
    id: Box<str>,
    joints_range: std::ops::Range<usize>,
    pub(crate) clip_bindings: Vec<DenseClipBinding>,
}

#[derive(Clone, Copy)]
struct JointVerifySlot {
    handle: EntityHandle,
    rig_idx: u16,
    joint_global_idx: u16,
}

/// Cached dense joint & clip-binding table across all rigs in a world.
///
/// Verified in a single zero-allocation pass over `world.iter_handles::<Joint>()`.
/// Steady-state ticks perform zero sorting, zero `String` allocations, and zero binary
/// searches for joint lookup or clip track binding.
#[derive(Default)]
pub(crate) struct DenseRigTable {
    rigs: Vec<DenseRig>,
    joints: Vec<DenseJoint>,
    /// Contiguous rest poses strictly parallel to `joints` for `clone_from_slice` initialization.
    rest_poses: Vec<Transform>,
    /// Parallel to `world.iter_handles::<Joint>()` for zero-alloc steady-state verification.
    verify_order: Vec<JointVerifySlot>,
    /// Dense `EntityHandle::index() -> rig_idx` table for O(1) lookup by rig `EntityHandle`.
    handle_to_rig: Vec<Option<u16>>,
}

impl DenseRigTable {
    fn is_in_sync<W: crate::world_read::AnimWorldRead>(&self, world: &W) -> Result<bool, String> {
        if !world.has_component_type::<Joint>() {
            return Ok(self.verify_order.is_empty());
        }
        // First verify every cached rig's EntityHandle still points to the same rig UUID.
        for rig in &self.rigs {
            let expected = world.entity_handle(rig.id.as_ref())?;
            if expected != rig.handle {
                return Ok(false);
            }
        }
        let mut count = 0usize;
        let mut mismatch = false;
        let mut err: Option<String> = None;
        world.for_each_handle::<Joint>(|handle, joint| {
            if mismatch || err.is_some() {
                return;
            }
            let Some(&slot) = self.verify_order.get(count) else {
                mismatch = true;
                return;
            };
            if slot.handle != handle {
                mismatch = true;
                return;
            }
            let dj = &self.joints[slot.joint_global_idx as usize];
            let dr = &self.rigs[slot.rig_idx as usize];
            let parent_handle = match world.parent_handle(handle) {
                Ok(h) => h,
                Err(e) => {
                    err = Some(e);
                    return;
                }
            };
            if dj.rest != joint.rest
                || dj.name.as_ref() != joint.name.as_str()
                || dr.id.as_ref() != joint.rig.as_str()
                || dj.parent_handle != parent_handle
            {
                mismatch = true;
                return;
            }
            count += 1;
        })?;
        if let Some(e) = err {
            return Err(e);
        }
        Ok(!mismatch && count == self.verify_order.len())
    }

    pub(crate) fn sync_from_world<W: crate::world_read::AnimWorldRead>(
        &mut self,
        world: &W,
    ) -> Result<(), String> {
        if self.is_in_sync(world)? {
            return Ok(());
        }
        self.rebuild_from_world(world)
    }

    fn rebuild_from_world<W: crate::world_read::AnimWorldRead>(
        &mut self,
        world: &W,
    ) -> Result<(), String> {
        self.rigs.clear();
        self.joints.clear();
        self.rest_poses.clear();
        self.verify_order.clear();
        self.handle_to_rig.clear();

        if !world.has_component_type::<Joint>() {
            return Ok(());
        }

        struct RawJoint {
            iter_pos: usize,
            handle: EntityHandle,
            parent_handle: Option<EntityHandle>,
            rig_id: String,
            name: String,
            entity_id: String,
            rest: Transform,
        }

        let mut raw = Vec::new();
        let mut iter_pos = 0usize;
        let mut err: Option<String> = None;
        world.for_each_handle::<Joint>(|handle, joint| {
            let pos = iter_pos;
            iter_pos += 1;
            if err.is_some() {
                return;
            }
            let entity_id = match world.entity_id(handle) {
                Ok(Some(id)) => id.to_owned(),
                Ok(None) => return,
                Err(e) => {
                    err = Some(e);
                    return;
                }
            };
            let parent_handle = match world.parent_handle(handle) {
                Ok(h) => h,
                Err(e) => {
                    err = Some(e);
                    return;
                }
            };
            raw.push(RawJoint {
                iter_pos: pos,
                handle,
                parent_handle,
                rig_id: joint.rig.clone(),
                name: joint.name.clone(),
                entity_id,
                rest: joint.rest.clone(),
            });
        })?;
        if let Some(e) = err {
            return Err(e);
        }
        if raw.is_empty() {
            return Ok(());
        }

        raw.sort_unstable_by(|a, b| a.rig_id.cmp(&b.rig_id).then_with(|| a.name.cmp(&b.name)));

        self.joints.reserve(raw.len());
        self.rest_poses.reserve(raw.len());
        self.verify_order.resize(
            raw.len(),
            JointVerifySlot {
                handle: raw[0].handle,
                rig_idx: 0,
                joint_global_idx: 0,
            },
        );

        let mut start = 0usize;
        while start < raw.len() {
            let rig_id = raw[start].rig_id.as_str();
            let mut end = start + 1;
            while end < raw.len() && raw[end].rig_id == rig_id {
                end += 1;
            }
            let rig_idx = self.rigs.len() as u16;
            let rig_handle = world.entity_handle(rig_id)?;
            let joints_start = self.joints.len();

            for item in &raw[start..end] {
                let global_idx = self.joints.len() as u16;
                self.joints.push(DenseJoint {
                    handle: item.handle,
                    parent_joint: None,
                    parent_handle: item.parent_handle,
                    rest: item.rest.clone(),
                    name: Box::from(item.name.as_str()),
                    entity_id: Box::from(item.entity_id.as_str()),
                });
                self.rest_poses.push(item.rest.clone());
                self.verify_order[item.iter_pos] = JointVerifySlot {
                    handle: item.handle,
                    rig_idx,
                    joint_global_idx: global_idx,
                };
            }
            let joints_end = self.joints.len();

            // Resolve dense parent_joint indices within this rig's joint slice.
            let local_len = joints_end - joints_start;
            for local_i in 0..local_len {
                if let Some(ph) = self.joints[joints_start + local_i].parent_handle {
                    for local_p in 0..local_len {
                        if self.joints[joints_start + local_p].handle == ph {
                            self.joints[joints_start + local_i].parent_joint = Some(local_p as u16);
                            break;
                        }
                    }
                }
            }

            // Pre-resolve clip track bindings for this rig if the Rig component exists.
            let mut clip_bindings = Vec::new();
            if let Some(rh) = rig_handle
                && let Some(rig) = world.get_by_handle::<Rig>(rh)?
            {
                let rig_joints = &self.joints[joints_start..joints_end];
                clip_bindings.reserve(rig.clips.len());
                for (clip_name, clip) in &rig.clips {
                    let mut tracks = Vec::with_capacity(clip.tracks.len());
                    let mut all_resolved = true;
                    for track in &clip.tracks {
                        if let Ok(j_idx) = rig_joints
                            .binary_search_by(|j| j.name.as_ref().cmp(track.joint.as_str()))
                        {
                            tracks.push(BoundTrack {
                                joint_idx: j_idx as u16,
                                property: track.property,
                            });
                        } else {
                            all_resolved = false;
                            break;
                        }
                    }
                    if all_resolved {
                        clip_bindings.push(DenseClipBinding {
                            name: Box::from(clip_name.as_str()),
                            tracks,
                        });
                    }
                }
            }

            if let Some(rh) = rig_handle {
                let idx = rh.index();
                if self.handle_to_rig.len() <= idx {
                    self.handle_to_rig.resize(idx + 1, None);
                }
                self.handle_to_rig[idx] = Some(rig_idx);
            }

            self.rigs.push(DenseRig {
                handle: rig_handle,
                id: Box::from(rig_id),
                joints_range: joints_start..joints_end,
                clip_bindings,
            });
            start = end;
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn rig_for_handle(
        &self,
        handle: EntityHandle,
    ) -> (&[DenseJoint], &[Transform], &[DenseClipBinding]) {
        if let Some(&Some(rig_idx)) = self.handle_to_rig.get(handle.index()) {
            let rig = &self.rigs[rig_idx as usize];
            (
                &self.joints[rig.joints_range.clone()],
                &self.rest_poses[rig.joints_range.clone()],
                &rig.clip_bindings,
            )
        } else {
            (&[], &[], &[])
        }
    }

    fn cap(&mut self) {
        if self.joints.len() > MAX_DENSE_RIG_JOINTS_CAP {
            self.rigs.clear();
            self.joints.clear();
            self.joints.shrink_to_fit();
            self.rest_poses.clear();
            self.rest_poses.shrink_to_fit();
            self.verify_order.clear();
            self.verify_order.shrink_to_fit();
            self.handle_to_rig.clear();
            self.handle_to_rig.shrink_to_fit();
        }
    }
}

pub(crate) fn take_dense_rig_table(world: &EngineWorld) -> DenseRigTable {
    take_dense_rig_table_read(world).expect("EngineWorld dense rig table sync")
}

pub(crate) fn take_dense_rig_table_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
) -> Result<DenseRigTable, String> {
    let mut table = DENSE_RIG_TABLE_CACHE.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    table.sync_from_world(world)?;
    Ok(table)
}

pub(crate) fn return_dense_rig_table(mut table: DenseRigTable) {
    table.cap();
    DENSE_RIG_TABLE_CACHE.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            *s = table;
        }
    });
}

#[derive(Default)]
struct RigUpdateScratch {
    rig_handles: Vec<EntityHandle>,
    poses: Vec<Transform>,
    pose_slots: Vec<Vec<Transform>>,
}

pub(crate) fn joints_by_rig(world: &EngineWorld) -> BTreeMap<String, RigJoints> {
    joints_by_rig_read(world).unwrap_or_default()
}
pub(crate) fn joints_by_rig_read<W: crate::world_read::AnimWorldRead>(
    world: &W,
) -> Result<BTreeMap<String, RigJoints>, String> {
    let mut by_rig: BTreeMap<String, RigJoints> = BTreeMap::new();
    if world.has_component_type::<Joint>() {
        world.for_each::<Joint>(|id, joint| {
            by_rig
                .entry(joint.rig.clone())
                .or_default()
                .insert(joint.name.clone(), (id.to_owned(), joint.rest.clone()));
        })?;
    }
    Ok(by_rig)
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
        if rig.clips.is_empty() {
            return Err("Rig clips_asset must be hydrated before runtime playback".into());
        }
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
        crate::animation::sample_keyframes_into_transform(
            track.property,
            &track.keys,
            tick,
            &mut dst[idx],
        )?;
    }
    Ok(())
}

/// Validate `rig` and check whether pre-resolved `clip_bindings` still match `rig.clips`
/// against `joints`. When bindings match (steady state), duplicate track detection uses an
/// O(1) stack bitset instead of sorting track names, and sampling can index directly by `u16`.
pub(crate) fn validate_rig_with_dense(
    rig: &Rig,
    joints: &[DenseJoint],
    clip_bindings: &[DenseClipBinding],
) -> Result<bool, String> {
    if let Some(asset_id) = &rig.clips_asset
        && !engine_model::is_lowercase_sha256(asset_id)
    {
        return Err("Rig clips_asset must be a 64-character lowercase SHA256 content ID".into());
    }
    if rig.clips.is_empty() {
        if rig.clips_asset.is_none() {
            return Err("A rig requires 1..32 named clips".into());
        }
        if rig.autoplay.as_ref().is_some_and(|name| !valid_name(name)) {
            return Err("Autoplay must name a valid rig clip".into());
        }
        return Ok(false);
    }
    if rig.clips.len() > 32 {
        return Err("A rig requires 1..32 named clips".into());
    }
    if rig
        .autoplay
        .as_ref()
        .is_some_and(|name| !rig.clips.contains_key(name))
    {
        return Err("Autoplay must name an existing rig clip".into());
    }
    if clip_bindings.len() != rig.clips.len() || joints.len() > MAX_JOINTS {
        validate_rig_clips(&rig.clips)?;
        return Ok(false);
    }

    let mut total_keys = 0usize;
    for ((clip_name, clip), binding) in rig.clips.iter().zip(clip_bindings.iter()) {
        if clip_name.as_str() != binding.name.as_ref()
            || clip.tracks.len() != binding.tracks.len()
            || !valid_name(clip_name)
            || clip.tracks.len() > MAX_JOINTS * 3
            || clip.tracks.is_empty()
        {
            validate_rig_clips(&rig.clips)?;
            return Ok(false);
        }
        crate::animation::validate_markers(&clip.markers, clip.duration_ticks)?;
        // 128 joints * 3 transform properties = 384 bits = 6 u64s on stack.
        let mut seen = [0u64; 6];
        for (track, bound) in clip.tracks.iter().zip(binding.tracks.iter()) {
            let j_idx = bound.joint_idx as usize;
            let Some(joint) = joints.get(j_idx) else {
                validate_rig_clips(&rig.clips)?;
                return Ok(false);
            };
            if joint.name.as_ref() != track.joint.as_str() || bound.property != track.property {
                validate_rig_clips(&rig.clips)?;
                return Ok(false);
            }
            let prop_idx = match track.property {
                AnimationProperty::Translation => 0usize,
                AnimationProperty::Rotation => 1usize,
                AnimationProperty::Scale => 2usize,
                _ => {
                    return Err(
                        "Rig tracks require unique joint/property targets and transform properties"
                            .into(),
                    );
                }
            };
            let bit = j_idx * 3 + prop_idx;
            let word = bit >> 6;
            let mask = 1u64 << (bit & 63);
            if (seen[word] & mask) != 0 {
                return Err(
                    "Rig tracks require unique joint/property targets and transform properties"
                        .into(),
                );
            }
            seen[word] |= mask;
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
    Ok(true)
}

#[inline]
pub(crate) fn apply_clip_tracks_bound(
    bindings: &[BoundTrack],
    dst: &mut [Transform],
    clip: &RigClip,
    tick: u32,
) -> Result<(), String> {
    debug_assert_eq!(bindings.len(), clip.tracks.len());
    for (bound, track) in bindings.iter().zip(clip.tracks.iter()) {
        crate::animation::sample_keyframes_into_transform(
            bound.property,
            &track.keys,
            tick,
            &mut dst[bound.joint_idx as usize],
        )?;
    }
    Ok(())
}

pub(crate) fn apply_clip_tracks_into_slice_dense(
    joints: &[DenseJoint],
    dst: &mut [Transform],
    clip: &RigClip,
    tick: u32,
) -> Result<(), String> {
    debug_assert_eq!(joints.len(), dst.len());
    for track in &clip.tracks {
        let idx = joints
            .binary_search_by(|j| j.name.as_ref().cmp(track.joint.as_str()))
            .map_err(|_| "Rig track names a missing joint")?;
        crate::animation::sample_keyframes_into_transform(
            track.property,
            &track.keys,
            tick,
            &mut dst[idx],
        )?;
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
    if rig.clips.is_empty() {
        return Err("Rig clips_asset must be hydrated before runtime playback".into());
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
const PARALLEL_RIG_THRESHOLD: usize = 4;

struct PendingRigEvents {
    handle: EntityHandle,
    markers: Vec<String>,
    looped: bool,
    finished: bool,
    clip_name: Option<String>,
}

/// Pure scalar/metadata plan for advancing one rig without cloning `RigBlend::from_pose`.
struct PendingRigStep {
    handle: EntityHandle,
    clip_idx: Option<usize>,
    position_ticks: u32,
    cycles: u64,
    playing: bool,
    /// `Some(next_elapsed)` when an active crossfade continues; `None` when no blend or blend finishes.
    blend_elapsed_ticks: Option<u32>,
    blend_duration_ticks: u32,
    clear_blend: bool,
    events: PendingRigEvents,
}

fn finish_rig_events(world: &mut EngineWorld, events: PendingRigEvents) -> Result<(), String> {
    let PendingRigEvents {
        handle,
        markers,
        looped,
        finished,
        clip_name,
    } = events;
    let has_any = !markers.is_empty() || looped || finished;
    let id = match world.entity_id(handle) {
        Some(id) => id,
        None => return Ok(()),
    };
    let deactivated = !finished && !world.is_entity_active(id);
    if !has_any && !deactivated {
        return Ok(());
    }
    let id_owned = id.to_owned();
    let clip_name = if deactivated && clip_name.is_none() {
        world
            .get_by_handle::<RigState>(handle)
            .and_then(|s| s.clip.clone())
    } else {
        clip_name
    };
    for marker in markers {
        behavior_animation::record(
            world,
            &id_owned,
            AnimationProducer::Rig,
            AnimationOccurrence {
                clip: clip_name.clone().unwrap(),
                kind: AnimationOccurrenceKind::Marker,
                marker: Some(marker.clone()),
            },
        )?;
        world.emit("rig.marker", &id_owned, None, &marker);
    }
    if looped {
        behavior_animation::record(
            world,
            &id_owned,
            AnimationProducer::Rig,
            AnimationOccurrence {
                clip: clip_name.clone().unwrap(),
                kind: AnimationOccurrenceKind::Looped,
                marker: None,
            },
        )?;
        world.emit("rig.looped", &id_owned, None, clip_name.as_deref().unwrap());
    }
    if finished || deactivated {
        behavior_animation::record(
            world,
            &id_owned,
            AnimationProducer::Rig,
            AnimationOccurrence {
                clip: clip_name.clone().unwrap(),
                kind: AnimationOccurrenceKind::Finished,
                marker: None,
            },
        )?;
        world.emit(
            "rig.finished",
            &id_owned,
            None,
            clip_name.as_deref().unwrap(),
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn start_parallel(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    clip: &str,
    fade_ticks: u32,
    restart: bool,
    pending_rig_state: &mut Option<RigState>,
    pending_transforms: &mut BTreeMap<String, Transform>,
    pending_modifiers: &mut Vec<crate::ik::PreparedModifiers>,
) -> Result<(), String> {
    if fade_ticks > 3600 {
        return Err("Crossfade exceeds 3600 ticks".into());
    }
    let rig = world.get::<Rig>(id)?.ok_or("Entity has no rig")?;
    if !rig.clips.contains_key(clip) {
        return Err("Unknown rig clip".into());
    }
    if world.get::<crate::AnimationBlendGraph>(id)?.is_some()
        || crate::animation_controller::owns_read(world, id)?
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    let rig_joints = joints_read(world, id)?;
    if pending_rig_state.is_none() && world.get::<RigState>(id)?.is_none() {
        if rig.clips.is_empty() {
            return Err("Rig clips_asset must be hydrated before runtime playback".into());
        }
        let init_state = RigState {
            clip: rig.autoplay.clone(),
            playing: rig.autoplay.is_some(),
            ..Default::default()
        };
        let mut init_poses = base_poses_from_rig(rig, &init_state, &rig_joints, false)?;
        let modifiers = crate::ik::prepare_sample(world, id, &mut init_poses)?;
        for name in init_poses.keys() {
            if world.get::<Transform>(&rig_joints[name].0)?.is_none() {
                return Err("Joint transform is missing".into());
            }
        }
        *pending_rig_state = Some(init_state);
        pending_modifiers.push(modifiers);
        for (name, pose) in init_poses {
            pending_transforms.insert(rig_joints[&name].0.clone(), pose);
        }
    }
    let current_clip = pending_rig_state
        .as_ref()
        .or(world.get::<RigState>(id)?)
        .and_then(|s| s.clip.as_deref());
    if !restart && current_clip == Some(clip) {
        return Ok(());
    }
    let blend = if fade_ticks == 0 {
        None
    } else {
        let from_pose = if crate::ik::owns_rig_read(world, id)? {
            let cur_state = pending_rig_state
                .as_ref()
                .or(world.get::<RigState>(id)?)
                .ok_or("Rig state has not been initialized")?;
            base_poses_from_rig(rig, cur_state, &rig_joints, false)?
        } else {
            let mut map = BTreeMap::new();
            for (name, (joint_id, _)) in &rig_joints {
                let pose = pending_transforms
                    .get(joint_id)
                    .or(world.get::<Transform>(joint_id)?)
                    .cloned()
                    .ok_or("Missing joint transform".to_owned())?;
                map.insert(name.clone(), pose);
            }
            map
        };
        Some(RigBlend {
            duration_ticks: fade_ticks,
            elapsed_ticks: 0,
            from_pose,
        })
    };
    let next_state = RigState {
        clip: Some(clip.into()),
        playing: true,
        position_ticks: 0,
        cycles: 0,
        blend,
    };
    let mut poses = base_poses_from_rig(rig, &next_state, &rig_joints, false)?;
    let modifiers = crate::ik::prepare_sample(world, id, &mut poses)?;
    for name in poses.keys() {
        if world.get::<Transform>(&rig_joints[name].0)?.is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    *pending_rig_state = Some(next_state);
    pending_modifiers.push(modifiers);
    for (name, pose) in poses {
        pending_transforms.insert(rig_joints[&name].0.clone(), pose);
    }
    Ok(())
}

pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    update_with_mode(world, true)
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<Rig>() {
        return Ok(());
    }
    let has_blend = world.has_component_type::<crate::AnimationBlendGraph>();
    let has_controller = world.has_component_type::<crate::AnimationController>();
    let has_ik = world.has_component_type::<crate::TwoBoneIk>()
        || world.has_component_type::<crate::FullBodyIk>()
        || world.has_component_type::<crate::FootPlant>()
        || world.has_component_type::<crate::JointConstraint>();
    let mut rig_handles = Vec::new();
    for (handle, _) in world.iter_handles::<Rig>()? {
        if (has_blend
            && world
                .get_by_handle::<crate::AnimationBlendGraph>(handle)?
                .is_some())
            || (has_controller
                && world
                    .get_by_handle::<crate::AnimationController>(handle)?
                    .is_some())
        {
            continue;
        }
        rig_handles.push(handle);
    }
    if rig_handles.is_empty() {
        return Ok(());
    }

    let dense_table = take_dense_rig_table_read(world)?;
    let result = (|| -> Result<(), String> {
        let mut rig_state_writes = Vec::new();
        let mut transform_writes = Vec::new();
        let mut obs_writes = Vec::new();
        let mut poses = Vec::new();

        for handle in rig_handles {
            let id = world.entity_id(handle)?.ok_or("Unknown rig entity")?;
            let rig = world
                .get_by_handle::<Rig>(handle)?
                .ok_or("Entity has no rig")?;
            let (rig_joints, rest_poses, clip_bindings) = dense_table.rig_for_handle(handle);

            let (state_cow, freshly_initialized) = match world.get_by_handle::<RigState>(handle)? {
                Some(existing) => (std::borrow::Cow::Borrowed(existing), false),
                None => {
                    if rig.clips.is_empty() {
                        return Err(
                            "Rig clips_asset must be hydrated before runtime playback".into()
                        );
                    }
                    let init_state = RigState {
                        clip: rig.autoplay.clone(),
                        playing: rig.autoplay.is_some(),
                        ..Default::default()
                    };
                    validate_rig_state(&init_state)?;
                    (std::borrow::Cow::Owned(init_state), true)
                }
            };

            let existing_obs = world.get_by_handle::<crate::AnimationObservations>(handle)?;
            let mut obs = existing_obs.cloned().unwrap_or_default();
            let source_hash = if obs.streams.contains_key(&AnimationProducer::Rig) {
                String::new()
            } else {
                behavior_animation::source_hash_read(world, id, AnimationProducer::Rig)?
            };
            let mut obs_dirty = behavior_animation::begin_frame_in_place(
                &mut obs,
                AnimationProducer::Rig,
                world.tick(),
                &source_hash,
            );

            validate_rig_state(state_cow.as_ref())?;
            let active = world.is_entity_active(id)?;
            if !state_cow.playing || !active {
                if freshly_initialized {
                    let clip_idx = state_cow
                        .clip
                        .as_deref()
                        .and_then(|name| rig.clips.keys().position(|k| k.as_str() == name));
                    evaluate_rig_poses_dense(
                        rig,
                        state_cow.clip.as_deref(),
                        clip_idx,
                        state_cow.position_ticks,
                        None,
                        rig_joints,
                        rest_poses,
                        clip_bindings,
                        &mut poses,
                        true,
                    )?;
                    stage_rig_commit_parallel(
                        world,
                        id,
                        state_cow.into_owned(),
                        &poses,
                        rig_joints,
                        has_ik,
                        &mut rig_state_writes,
                        &mut transform_writes,
                        out,
                    )?;
                } else {
                    validate_rig_with_dense(rig, rig_joints, clip_bindings)?;
                }
                if obs_dirty {
                    obs_writes.push((id.to_owned(), obs));
                }
                continue;
            }

            let clip_name_ref = state_cow.clip.as_deref().ok_or("Playing rig has no clip")?;
            let mut clip_idx = None;
            let mut found_clip = None;
            for (i, (k, v)) in rig.clips.iter().enumerate() {
                if k.as_str() == clip_name_ref {
                    clip_idx = Some(i);
                    found_clip = Some(v);
                    break;
                }
            }
            let clip = found_clip.ok_or("Unknown rig clip")?;
            if clip.duration_ticks == 0 {
                validate_rig(rig)?;
            }
            if state_cow.position_ticks > clip.duration_ticks {
                return Err("Rig state exceeds clip duration".into());
            }
            let previous = state_cow.position_ticks;
            let next = previous.saturating_add(1);
            let looped = clip.looped && next >= clip.duration_ticks;
            let (next_position, next_cycles) = if looped {
                let cycles = state_cow
                    .cycles
                    .checked_add(1)
                    .filter(|v| *v <= engine_core::MAX_TICK)
                    .ok_or("Rig cycle limit")?;
                (0u32, cycles)
            } else {
                (next.min(clip.duration_ticks), state_cow.cycles)
            };
            let (blend_elapsed_ticks, blend_duration_ticks, clear_blend) =
                if let Some(blend) = &state_cow.blend {
                    let next_elapsed = blend.elapsed_ticks + 1;
                    if next_elapsed >= blend.duration_ticks {
                        (None, 0, true)
                    } else {
                        (Some(next_elapsed), blend.duration_ticks, false)
                    }
                } else {
                    (None, 0, false)
                };
            let next_playing = !(!clip.looped
                && next_position == clip.duration_ticks
                && blend_elapsed_ticks.is_none());
            let markers: Vec<_> = if clip.markers.is_empty() {
                Vec::new()
            } else {
                clip.markers
                    .iter()
                    .filter(|marker| {
                        (marker.tick > previous && marker.tick <= next.min(clip.duration_ticks))
                            || (looped && marker.tick == 0)
                    })
                    .map(|marker| marker.name.clone())
                    .collect()
            };
            let finished = !next_playing;

            let blend_arg = blend_elapsed_ticks.and_then(|elapsed| {
                state_cow
                    .blend
                    .as_ref()
                    .map(|b| (b, elapsed, blend_duration_ticks))
            });
            evaluate_rig_poses_dense(
                rig,
                state_cow.clip.as_deref(),
                clip_idx,
                next_position,
                blend_arg,
                rig_joints,
                rest_poses,
                clip_bindings,
                &mut poses,
                true,
            )?;

            let mut next_state = state_cow.into_owned();
            next_state.position_ticks = next_position;
            next_state.cycles = next_cycles;
            next_state.playing = next_playing;
            if clear_blend {
                next_state.blend = None;
            } else if let (Some(elapsed), Some(blend)) =
                (blend_elapsed_ticks, &mut next_state.blend)
            {
                blend.elapsed_ticks = elapsed;
            }

            let clip_name = next_state.clip.clone();
            stage_rig_commit_parallel(
                world,
                id,
                next_state,
                &poses,
                rig_joints,
                has_ik,
                &mut rig_state_writes,
                &mut transform_writes,
                out,
            )?;

            for marker in markers {
                behavior_animation::record_in_place(
                    &mut obs,
                    AnimationProducer::Rig,
                    world.tick(),
                    &source_hash,
                    AnimationOccurrence {
                        clip: clip_name.clone().unwrap(),
                        kind: AnimationOccurrenceKind::Marker,
                        marker: Some(marker.clone()),
                    },
                )?;
                obs_dirty = true;
                out.emit("rig.marker", id, None, marker);
            }
            if looped {
                let name = clip_name.clone().unwrap();
                behavior_animation::record_in_place(
                    &mut obs,
                    AnimationProducer::Rig,
                    world.tick(),
                    &source_hash,
                    AnimationOccurrence {
                        clip: name.clone(),
                        kind: AnimationOccurrenceKind::Looped,
                        marker: None,
                    },
                )?;
                obs_dirty = true;
                out.emit("rig.looped", id, None, name);
            }
            if finished {
                let name = clip_name.clone().unwrap();
                behavior_animation::record_in_place(
                    &mut obs,
                    AnimationProducer::Rig,
                    world.tick(),
                    &source_hash,
                    AnimationOccurrence {
                        clip: name.clone(),
                        kind: AnimationOccurrenceKind::Finished,
                        marker: None,
                    },
                )?;
                obs_dirty = true;
                out.emit("rig.finished", id, None, name);
            }
            if obs_dirty {
                obs_writes.push((id.to_owned(), obs));
            }
        }

        if !rig_state_writes.is_empty() {
            out.set_components(rig_state_writes)?;
        }
        if !transform_writes.is_empty() {
            out.set_components(transform_writes)?;
        }
        if !obs_writes.is_empty() {
            out.set_components(obs_writes)?;
        }
        Ok(())
    })();
    return_dense_rig_table(dense_table);
    result
}

#[allow(clippy::too_many_arguments)]
fn stage_rig_commit_parallel(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    state: RigState,
    poses: &[Transform],
    joints: &[DenseJoint],
    has_ik: bool,
    rig_state_writes: &mut Vec<(String, RigState)>,
    transform_writes: &mut Vec<(String, Transform)>,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if has_ik && crate::ik::owns_rig_read(world, id)? {
        let mut pose_map: BTreeMap<String, Transform> = joints
            .iter()
            .zip(poses.iter().cloned())
            .map(|(j, pose)| (j.name.to_string(), pose))
            .collect();
        let modifiers = crate::ik::prepare_sample(world, id, &mut pose_map)?;
        for joint in joints {
            if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
                return Err("Joint transform is missing".into());
            }
        }
        rig_state_writes.push((id.to_owned(), state));
        modifiers.commit_parallel(out)?;
        for joint in joints {
            if let Some(pose) = pose_map.remove(joint.name.as_ref()) {
                transform_writes.push((joint.entity_id.to_string(), pose));
            }
        }
        return Ok(());
    }
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle)?.is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    rig_state_writes.push((id.to_owned(), state));
    for (joint, pose) in joints.iter().zip(poses.iter()) {
        transform_writes.push((joint.entity_id.to_string(), pose.clone()));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn evaluate_rig_poses_dense(
    rig: &Rig,
    clip_name: Option<&str>,
    clip_idx: Option<usize>,
    position_ticks: u32,
    blend: Option<(&RigBlend, u32, u32)>,
    joints: &[DenseJoint],
    rest_poses: &[Transform],
    clip_bindings: &[DenseClipBinding],
    out: &mut Vec<Transform>,
    validate: bool,
) -> Result<(), String> {
    let bindings_valid = if validate {
        validate_rig_with_dense(rig, joints, clip_bindings)?
    } else {
        clip_bindings.len() == rig.clips.len()
    };
    if rig.clips.is_empty() {
        return Err("Rig clips_asset must be hydrated before runtime playback".into());
    }
    for rest in rest_poses {
        validate_pose(rest)?;
    }
    out.clear();
    out.extend_from_slice(rest_poses);
    if let Some(name) = clip_name {
        let clip = rig
            .clips
            .get(name)
            .ok_or("Rig state names an unknown clip")?;
        if position_ticks > clip.duration_ticks {
            return Err("Rig state exceeds clip duration".into());
        }
        if bindings_valid
            && let Some(c_idx) = clip_idx
            && let Some(binding) = clip_bindings.get(c_idx)
            && binding.name.as_ref() == name
            && binding.tracks.len() == clip.tracks.len()
        {
            apply_clip_tracks_bound(&binding.tracks, out, clip, position_ticks)?;
        } else {
            apply_clip_tracks_into_slice_dense(joints, out, clip, position_ticks)?;
        }
    }
    if let Some((blend_ref, elapsed_ticks, duration_ticks)) = blend {
        if joints.len() != blend_ref.from_pose.len()
            || !joints
                .iter()
                .map(|j| j.name.as_ref())
                .eq(blend_ref.from_pose.keys().map(String::as_str))
        {
            return Err("Crossfade source must contain every rig joint exactly".into());
        }
        let amount = elapsed_ticks as f32 / duration_ticks as f32;
        for (pose, from) in out.iter_mut().zip(blend_ref.from_pose.values()) {
            *pose = blend_pose(from, pose, amount);
        }
    }
    Ok(())
}

fn ensure_state_with_dense_joints(
    world: &mut EngineWorld,
    handle: EntityHandle,
    joints: &[DenseJoint],
    rest_poses: &[Transform],
    clip_bindings: &[DenseClipBinding],
    poses: &mut Vec<Transform>,
) -> Result<(), String> {
    if world
        .get_by_handle::<crate::AnimationBlendGraph>(handle)
        .is_some()
        || world
            .get_by_handle::<crate::AnimationController>(handle)
            .is_some()
    {
        return Err("Rig playback is owned by its animation blend graph".into());
    }
    if world.get_by_handle::<RigState>(handle).is_none() {
        let rig = world
            .get_by_handle::<Rig>(handle)
            .ok_or("Entity has no rig")?;
        if rig.clips.is_empty() {
            return Err("Rig clips_asset must be hydrated before runtime playback".into());
        }
        let state = RigState {
            clip: rig.autoplay.clone(),
            playing: rig.autoplay.is_some(),
            ..Default::default()
        };
        let clip_idx = state
            .clip
            .as_deref()
            .and_then(|name| rig.clips.keys().position(|k| k.as_str() == name));
        validate_rig_state(&state)?;
        evaluate_rig_poses_dense(
            rig,
            state.clip.as_deref(),
            clip_idx,
            state.position_ticks,
            None,
            joints,
            rest_poses,
            clip_bindings,
            poses,
            true,
        )?;
        commit_rig_state_insert_dense(world, handle, state, poses, joints)?;
    }
    Ok(())
}

fn commit_rig_state_insert_dense(
    world: &mut EngineWorld,
    handle: EntityHandle,
    state: RigState,
    poses: &[Transform],
    joints: &[DenseJoint],
) -> Result<(), String> {
    let id = world
        .entity_id(handle)
        .ok_or("Unknown rig entity")?
        .to_owned();
    if crate::ik::owns_rig(world, &id) {
        let pose_map: BTreeMap<String, Transform> = joints
            .iter()
            .zip(poses.iter().cloned())
            .map(|(j, pose)| (j.name.to_string(), pose))
            .collect();
        let rig_joints: RigJoints = joints
            .iter()
            .map(|j| {
                (
                    j.name.to_string(),
                    (j.entity_id.to_string(), j.rest.clone()),
                )
            })
            .collect();
        return commit_rig_state_with_poses(world, &id, state, pose_map, &rig_joints);
    }
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle).is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    if let Some(current) = world.get_mut_by_handle::<RigState>(handle) {
        *current = state;
    } else {
        world.insert(&id, state)?;
    }
    for (joint, pose) in joints.iter().zip(poses.iter()) {
        *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
    }
    Ok(())
}

fn commit_rig_step_in_place_dense(
    world: &mut EngineWorld,
    step: &PendingRigStep,
    poses: &[Transform],
    joints: &[DenseJoint],
    has_ik: bool,
) -> Result<(), String> {
    if has_ik {
        let id = world
            .entity_id(step.handle)
            .ok_or("Unknown rig entity")?
            .to_owned();
        if crate::ik::owns_rig(world, &id) {
            let mut next_state = world
                .get_by_handle::<RigState>(step.handle)
                .unwrap()
                .clone();
            next_state.position_ticks = step.position_ticks;
            next_state.cycles = step.cycles;
            next_state.playing = step.playing;
            if step.clear_blend {
                next_state.blend = None;
            } else if let (Some(elapsed), Some(blend)) =
                (step.blend_elapsed_ticks, &mut next_state.blend)
            {
                blend.elapsed_ticks = elapsed;
            }
            let pose_map: BTreeMap<String, Transform> = joints
                .iter()
                .zip(poses.iter().cloned())
                .map(|(j, pose)| (j.name.to_string(), pose))
                .collect();
            let rig_joints: RigJoints = joints
                .iter()
                .map(|j| {
                    (
                        j.name.to_string(),
                        (j.entity_id.to_string(), j.rest.clone()),
                    )
                })
                .collect();
            return commit_rig_state_with_poses(world, &id, next_state, pose_map, &rig_joints);
        }
    }
    for joint in joints {
        if world.get_by_handle::<Transform>(joint.handle).is_none() {
            return Err("Joint transform is missing".into());
        }
    }
    let current = world.get_mut_by_handle::<RigState>(step.handle).unwrap();
    current.position_ticks = step.position_ticks;
    current.cycles = step.cycles;
    current.playing = step.playing;
    if step.clear_blend {
        current.blend = None;
    } else if let (Some(elapsed), Some(blend)) = (step.blend_elapsed_ticks, &mut current.blend) {
        blend.elapsed_ticks = elapsed;
    }
    for (joint, pose) in joints.iter().zip(poses.iter()) {
        *world.get_mut_by_handle::<Transform>(joint.handle).unwrap() = pose.clone();
    }
    Ok(())
}

fn prepare_rig_step_dense(
    world: &mut EngineWorld,
    handle: EntityHandle,
    rig_joints: &[DenseJoint],
    rest_poses: &[Transform],
    clip_bindings: &[DenseClipBinding],
    poses: &mut Vec<Transform>,
    has_activation: bool,
) -> Result<Option<PendingRigStep>, String> {
    ensure_state_with_dense_joints(world, handle, rig_joints, rest_poses, clip_bindings, poses)?;
    behavior_animation::begin_frame_by_handle(world, handle, AnimationProducer::Rig)?;
    let state = world.get_by_handle::<RigState>(handle).unwrap();
    validate_rig_state(state)?;
    let rig = world
        .get_by_handle::<Rig>(handle)
        .ok_or("Rig state requires Rig")?;
    let active = !has_activation || world.is_entity_active(world.entity_id(handle).unwrap());
    if !state.playing || !active {
        // Still validate live rig on inactive/paused rigs to preserve strict validation parity.
        validate_rig_with_dense(rig, rig_joints, clip_bindings)?;
        return Ok(None);
    }
    let clip_name_ref = state.clip.as_deref().ok_or("Playing rig has no clip")?;
    let mut clip_idx = None;
    let mut found_clip = None;
    for (i, (k, v)) in rig.clips.iter().enumerate() {
        if k.as_str() == clip_name_ref {
            clip_idx = Some(i);
            found_clip = Some(v);
            break;
        }
    }
    let clip = found_clip.ok_or("Unknown rig clip")?;
    if clip.duration_ticks == 0 {
        validate_rig(rig)?;
    }
    if state.position_ticks > clip.duration_ticks {
        return Err("Rig state exceeds clip duration".into());
    }
    let previous = state.position_ticks;
    let next = previous.saturating_add(1);
    let looped = clip.looped && next >= clip.duration_ticks;
    let (next_position, next_cycles) = if looped {
        let cycles = state
            .cycles
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Rig cycle limit")?;
        (0u32, cycles)
    } else {
        (next.min(clip.duration_ticks), state.cycles)
    };
    let (blend_elapsed_ticks, blend_duration_ticks, clear_blend) = if let Some(blend) = &state.blend
    {
        let next_elapsed = blend.elapsed_ticks + 1;
        if next_elapsed >= blend.duration_ticks {
            (None, 0, true)
        } else {
            (Some(next_elapsed), blend.duration_ticks, false)
        }
    } else {
        (None, 0, false)
    };
    let next_playing =
        !(!clip.looped && next_position == clip.duration_ticks && blend_elapsed_ticks.is_none());
    let markers: Vec<_> = if clip.markers.is_empty() {
        Vec::new()
    } else {
        clip.markers
            .iter()
            .filter(|marker| {
                (marker.tick > previous && marker.tick <= next.min(clip.duration_ticks))
                    || (looped && marker.tick == 0)
            })
            .map(|marker| marker.name.clone())
            .collect()
    };
    let finished = !next_playing;
    let needs_clip_name = !markers.is_empty() || looped || finished;
    let clip_name = needs_clip_name.then(|| state.clip.clone()).flatten();
    Ok(Some(PendingRigStep {
        handle,
        clip_idx,
        position_ticks: next_position,
        cycles: next_cycles,
        playing: next_playing,
        blend_elapsed_ticks,
        blend_duration_ticks,
        clear_blend,
        events: PendingRigEvents {
            handle,
            markers,
            looped,
            finished,
            clip_name,
        },
    }))
}

fn update_with_mode(world: &mut EngineWorld, parallel: bool) -> Result<(), String> {
    if !world.has_component_type::<Rig>() {
        return Ok(());
    }
    let has_blend = world.has_component_type::<crate::AnimationBlendGraph>();
    let has_controller = world.has_component_type::<crate::AnimationController>();
    let has_activation = world.has_activation_overrides();
    let has_ik = world.has_component_type::<crate::TwoBoneIk>()
        || world.has_component_type::<crate::FullBodyIk>()
        || world.has_component_type::<crate::FootPlant>()
        || world.has_component_type::<crate::JointConstraint>();
    let mut update_scratch = RIG_UPDATE_SCRATCH.with(|cell| {
        cell.try_borrow_mut()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default()
    });
    update_scratch.rig_handles.clear();
    for (handle, _) in world.iter_handles::<Rig>() {
        if (has_blend
            && world
                .get_by_handle::<crate::AnimationBlendGraph>(handle)
                .is_some())
            || (has_controller
                && world
                    .get_by_handle::<crate::AnimationController>(handle)
                    .is_some())
        {
            continue;
        }
        update_scratch.rig_handles.push(handle);
    }
    let rig_count = update_scratch.rig_handles.len();
    if rig_count == 0 {
        RIG_UPDATE_SCRATCH.with(|cell| {
            if let Ok(mut s) = cell.try_borrow_mut() {
                *s = update_scratch;
            }
        });
        return Ok(());
    }
    let dense_table = take_dense_rig_table(world);
    let result = (|| -> Result<(), String> {
        let rig_handles = &update_scratch.rig_handles[..rig_count];
        let use_parallel =
            parallel && rig_count >= PARALLEL_RIG_THRESHOLD && crate::parallel::worker_count() > 1;
        if !use_parallel {
            for &handle in rig_handles {
                let (rig_joints, rest_poses, clip_bindings) = dense_table.rig_for_handle(handle);
                let Some(step) = prepare_rig_step_dense(
                    world,
                    handle,
                    rig_joints,
                    rest_poses,
                    clip_bindings,
                    &mut update_scratch.poses,
                    has_activation,
                )?
                else {
                    continue;
                };
                {
                    let rig = world.get_by_handle::<Rig>(handle).unwrap();
                    let cur_state = world.get_by_handle::<RigState>(handle).unwrap();
                    let blend_arg = step.blend_elapsed_ticks.and_then(|elapsed| {
                        cur_state
                            .blend
                            .as_ref()
                            .map(|b| (b, elapsed, step.blend_duration_ticks))
                    });
                    evaluate_rig_poses_dense(
                        rig,
                        cur_state.clip.as_deref(),
                        step.clip_idx,
                        step.position_ticks,
                        blend_arg,
                        rig_joints,
                        rest_poses,
                        clip_bindings,
                        &mut update_scratch.poses,
                        true,
                    )?;
                }
                commit_rig_step_in_place_dense(
                    world,
                    &step,
                    &update_scratch.poses,
                    rig_joints,
                    has_ik,
                )?;
                finish_rig_events(world, step.events)?;
            }
            return Ok(());
        }

        // Phase 1: sequential initialization and scalar clock/marker advancement in canonical handle order.
        let mut pending = Vec::with_capacity(rig_count);
        for &handle in rig_handles {
            let (rig_joints, rest_poses, clip_bindings) = dense_table.rig_for_handle(handle);
            if let Some(step) = prepare_rig_step_dense(
                world,
                handle,
                rig_joints,
                rest_poses,
                clip_bindings,
                &mut update_scratch.poses,
                has_activation,
            )? {
                pending.push(step);
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        if pending.len() < PARALLEL_RIG_THRESHOLD {
            for step in pending {
                let (rig_joints, rest_poses, clip_bindings) =
                    dense_table.rig_for_handle(step.handle);
                {
                    let rig = world.get_by_handle::<Rig>(step.handle).unwrap();
                    let cur_state = world.get_by_handle::<RigState>(step.handle).unwrap();
                    let blend_arg = step.blend_elapsed_ticks.and_then(|elapsed| {
                        cur_state
                            .blend
                            .as_ref()
                            .map(|b| (b, elapsed, step.blend_duration_ticks))
                    });
                    evaluate_rig_poses_dense(
                        rig,
                        cur_state.clip.as_deref(),
                        step.clip_idx,
                        step.position_ticks,
                        blend_arg,
                        rig_joints,
                        rest_poses,
                        clip_bindings,
                        &mut update_scratch.poses,
                        true,
                    )?;
                }
                commit_rig_step_in_place_dense(
                    world,
                    &step,
                    &update_scratch.poses,
                    rig_joints,
                    has_ik,
                )?;
                finish_rig_events(world, step.events)?;
            }
            return Ok(());
        }

        // Phase 2: validate and evaluate independent rig poses concurrently into reused pose_slots.
        if update_scratch.pose_slots.len() < pending.len() {
            update_scratch
                .pose_slots
                .resize_with(pending.len(), Vec::new);
        }
        {
            let mut inputs = Vec::with_capacity(pending.len());
            for step in &pending {
                let rig = world
                    .get_by_handle::<Rig>(step.handle)
                    .ok_or("Entity has no rig")?;
                let cur_state = world.get_by_handle::<RigState>(step.handle).unwrap();
                let (rig_joints, rest_poses, clip_bindings) =
                    dense_table.rig_for_handle(step.handle);
                inputs.push((rig, cur_state, rig_joints, rest_poses, clip_bindings));
            }
            crate::parallel::try_for_each_chunk_mut(
                &mut update_scratch.pose_slots[..pending.len()],
                1,
                |start, out_chunk| {
                    for (offset, poses) in out_chunk.iter_mut().enumerate() {
                        let idx = start + offset;
                        let step = &pending[idx];
                        let (rig, cur_state, rig_joints, rest_poses, clip_bindings) = inputs[idx];
                        let blend_arg = step.blend_elapsed_ticks.and_then(|elapsed| {
                            cur_state
                                .blend
                                .as_ref()
                                .map(|b| (b, elapsed, step.blend_duration_ticks))
                        });
                        evaluate_rig_poses_dense(
                            rig,
                            cur_state.clip.as_deref(),
                            step.clip_idx,
                            step.position_ticks,
                            blend_arg,
                            rig_joints,
                            rest_poses,
                            clip_bindings,
                            poses,
                            true,
                        )?;
                    }
                    Ok::<(), String>(())
                },
            )?;
        }

        // Phase 3: sequential IK modifiers, world writes, and event emission in canonical handle order.
        for (idx, step) in pending.into_iter().enumerate() {
            let (rig_joints, _, _) = dense_table.rig_for_handle(step.handle);
            let poses = &update_scratch.pose_slots[idx];
            commit_rig_step_in_place_dense(world, &step, poses, rig_joints, has_ik)?;
            finish_rig_events(world, step.events)?;
        }
        Ok(())
    })();
    return_dense_rig_table(dense_table);
    update_scratch.poses.clear();
    if update_scratch.poses.capacity() > MAX_JOINTS {
        update_scratch.poses.shrink_to(MAX_JOINTS);
    }
    if update_scratch.pose_slots.len() > 64 {
        update_scratch.pose_slots.truncate(64);
        update_scratch.pose_slots.shrink_to(64);
    }
    if update_scratch.rig_handles.capacity() > 64 {
        update_scratch.rig_handles.clear();
        update_scratch.rig_handles.shrink_to(64);
    }
    RIG_UPDATE_SCRATCH.with(|cell| {
        if let Ok(mut s) = cell.try_borrow_mut() {
            *s = update_scratch;
        }
    });
    result
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<Rig>() {
        return Ok(());
    }
    let mut dense_table: Option<DenseRigTable> = None;
    let result = (|| -> Result<(), String> {
        for (handle, rig) in world.iter_handles::<Rig>() {
            let Some(state) = world.get_by_handle::<RigState>(handle) else {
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
            let id = world.entity_id(handle).unwrap();
            let needs_ik = crate::ik::owns_rig(world, id);
            if state.blend.is_some() || needs_ik {
                let table = dense_table.get_or_insert_with(|| take_dense_rig_table(world));
                let (rig_joints, rest_poses, clip_bindings) = table.rig_for_handle(handle);
                if let Some(blend) = &state.blend
                    && !rig_joints
                        .iter()
                        .map(|j| j.name.as_ref())
                        .eq(blend.from_pose.keys().map(String::as_str))
                {
                    return Err(
                        "Restored crossfade must include exactly this rig's joint names".into(),
                    );
                }
                if needs_ik {
                    let clip_idx = state
                        .clip
                        .as_deref()
                        .and_then(|name| rig.clips.keys().position(|k| k.as_str() == name));
                    let mut pose_vec = Vec::with_capacity(rig_joints.len());
                    let blend_arg = state
                        .blend
                        .as_ref()
                        .map(|b| (b, b.elapsed_ticks, b.duration_ticks));
                    evaluate_rig_poses_dense(
                        rig,
                        state.clip.as_deref(),
                        clip_idx,
                        state.position_ticks,
                        blend_arg,
                        rig_joints,
                        rest_poses,
                        clip_bindings,
                        &mut pose_vec,
                        true,
                    )?;
                    let mut poses: BTreeMap<String, Transform> = rig_joints
                        .iter()
                        .zip(pose_vec)
                        .map(|(j, p)| (j.name.to_string(), p))
                        .collect();
                    crate::ik::validate_sample(world, id, &mut poses)?;
                    for (joint, (_, pose)) in rig_joints.iter().zip(poses) {
                        if world.get_by_handle::<Transform>(joint.handle) != Some(&pose) {
                            return Err(
                                "Rig joint pose disagrees with base animation plus sampled IK"
                                    .into(),
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    })();
    if let Some(table) = dense_table {
        return_dense_rig_table(table);
    }
    result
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
                    clips_asset: None,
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
            crate::animation_observations::register(&mut builder).unwrap();
            crate::rig::register(&mut builder).unwrap();
            crate::ik::register(&mut builder).unwrap();
            crate::full_body_ik::register(&mut builder).unwrap();
            builder
                .add_startup_system(
                    engine_core::SystemDescriptor::new("rig.init"),
                    crate::rig::initialize,
                )
                .unwrap();
            builder
                .add_system(
                    engine_core::SystemDescriptor::new("features.rig"),
                    crate::rig::update,
                )
                .unwrap();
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

    #[test]
    fn dense_rig_table_four_rigs_parallel_state_hash_and_live_invalidation() {
        let make_clips = || {
            BTreeMap::from([(
                "walk".into(),
                RigClip {
                    duration_ticks: 8,
                    looped: true,
                    tracks: vec![
                        JointTrack {
                            joint: "hips".into(),
                            property: AnimationProperty::Translation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 0.0, 0.0],
                                },
                                Keyframe {
                                    tick: 4,
                                    value: vec![0.5, 0.2, -0.3],
                                },
                                Keyframe {
                                    tick: 8,
                                    value: vec![0.0, 0.0, 0.0],
                                },
                            ],
                        },
                        JointTrack {
                            joint: "spine".into(),
                            property: AnimationProperty::Rotation,
                            keys: vec![
                                Keyframe {
                                    tick: 0,
                                    value: vec![0.0, 0.0, 0.0, 1.0],
                                },
                                Keyframe {
                                    tick: 8,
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
                    markers: vec![],
                },
            )])
        };

        let run_four = |parallel: bool| -> String {
            let clips = make_clips();
            let mut entities = BTreeMap::new();
            let mut rig_ids = Vec::new();
            for i in 0..4_u32 {
                let rig_id = format!("00000000-0000-4000-8000-0000a000{:04x}", i + 1);
                let hips_id = format!("00000000-0000-4000-8000-0000a100{:04x}", i + 1);
                let spine_id = format!("00000000-0000-4000-8000-0000a200{:04x}", i + 1);
                let rig = Rig {
                    autoplay: Some("walk".into()),
                    clips_asset: None,
                    clips: clips.clone(),
                };
                entities.insert(
                    rig_id.clone(),
                    engine_model::EntityDef {
                        label: format!("rig4_{i}"),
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
                entities.insert(
                    hips_id.clone(),
                    engine_model::EntityDef {
                        label: format!("hips4_{i}"),
                        parent: Some(rig_id.clone()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (
                                JOINT.into(),
                                serde_json::to_value(Joint {
                                    rig: rig_id.clone(),
                                    name: "hips".into(),
                                    rest: Transform::default(),
                                })
                                .unwrap(),
                            ),
                        ]),
                    },
                );
                entities.insert(
                    spine_id,
                    engine_model::EntityDef {
                        label: format!("spine4_{i}"),
                        parent: Some(hips_id),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (
                                JOINT.into(),
                                serde_json::to_value(Joint {
                                    rig: rig_id.clone(),
                                    name: "spine".into(),
                                    rest: Transform::default(),
                                })
                                .unwrap(),
                            ),
                        ]),
                    },
                );
                rig_ids.push(rig_id);
            }
            let mut builder = EngineBuilder::new();
            crate::animation_observations::register(&mut builder).unwrap();
            crate::rig::register(&mut builder).unwrap();
            crate::ik::register(&mut builder).unwrap();
            crate::full_body_ik::register(&mut builder).unwrap();
            builder
                .add_startup_system(
                    engine_core::SystemDescriptor::new("rig.init"),
                    crate::rig::initialize,
                )
                .unwrap();
            builder
                .add_system(
                    engine_core::SystemDescriptor::new("features.rig"),
                    crate::rig::update,
                )
                .unwrap();
            let engine = builder
                .build(
                    engine_model::Scene {
                        schema_version: 1,
                        id: "11000000-0000-4000-8000-00000000a000".into(),
                        label: "four rig parity".into(),
                        entities,
                    },
                    7,
                )
                .unwrap();
            let updated = engine
                .edited_candidate(|world| {
                    for id in &rig_ids {
                        initialize_rig(world, id)?;
                    }
                    for _ in 0..10 {
                        update_with_mode(world, parallel)?;
                    }
                    // Mutate a joint rest pose in-place and confirm DenseRigTable invalidates cleanly.
                    let hips0 = "00000000-0000-4000-8000-0000a1000001";
                    world.get_mut::<Joint>(hips0).unwrap().rest.scale = [1.5, 1.5, 1.5];
                    update_with_mode(world, parallel)?;
                    assert_eq!(
                        world.get::<Transform>(hips0).unwrap().scale,
                        [1.5, 1.5, 1.5]
                    );
                    Ok(())
                })
                .unwrap();
            updated.checkpoint().unwrap().checksum
        };

        assert_eq!(run_four(false), run_four(true));
    }

    #[test]
    fn external_rig_clips_asset_validates_hydrates_and_preserves_inline_fallback() {
        use sha2::{Digest, Sha256};

        let rig_id = "00000000-0000-4000-8000-000000009001";
        let joint_id = "00000000-0000-4000-8000-000000009002";
        let clips = BTreeMap::from([(
            "idle".to_owned(),
            RigClip {
                duration_ticks: 10,
                looped: true,
                markers: vec![],
                tracks: vec![JointTrack {
                    joint: "root".into(),
                    property: AnimationProperty::Translation,
                    keys: vec![
                        Keyframe {
                            tick: 0,
                            value: vec![0.0, 0.0, 0.0],
                        },
                        Keyframe {
                            tick: 10,
                            value: vec![1.0, 0.0, 0.0],
                        },
                    ],
                }],
            },
        )]);
        let asset_bytes = serde_json::to_vec(&RigClipsAsset {
            format: RIG_CLIPS_FORMAT.into(),
            version: RIG_CLIPS_VERSION,
            clips: clips.clone(),
        })
        .unwrap();
        let asset_id = format!("{:x}", Sha256::digest(&asset_bytes));

        let make_builder = || {
            let mut builder = EngineBuilder::new();
            crate::animation_observations::register(&mut builder).unwrap();
            crate::rig::register(&mut builder).unwrap();
            crate::ik::register(&mut builder).unwrap();
            crate::full_body_ik::register(&mut builder).unwrap();
            builder
                .add_startup_system(
                    engine_core::SystemDescriptor::new("rig.init"),
                    crate::rig::initialize,
                )
                .unwrap();
            builder
                .add_system(
                    engine_core::SystemDescriptor::new("features.rig"),
                    crate::rig::update,
                )
                .unwrap();
            builder
        };
        let builder = make_builder();

        let make_scene = |rig_component: serde_json::Value| engine_model::Scene {
            schema_version: 1,
            id: "11000000-0000-4000-8000-000000009000".into(),
            label: "rig asset test".into(),
            entities: BTreeMap::from([
                (
                    rig_id.into(),
                    engine_model::EntityDef {
                        label: "Rig".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (RIG.into(), rig_component),
                        ]),
                    },
                ),
                (
                    joint_id.into(),
                    engine_model::EntityDef {
                        label: "Joint".into(),
                        parent: Some(rig_id.into()),
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (
                                JOINT.into(),
                                serde_json::to_value(Joint {
                                    rig: rig_id.into(),
                                    name: "root".into(),
                                    rest: Transform::default(),
                                })
                                .unwrap(),
                            ),
                        ]),
                    },
                ),
            ]),
        };

        // 1. Backwards-compatible inline scene validates and runs unchanged.
        let inline_scene = make_scene(json!({
            "autoplay": "idle",
            "clips": clips,
        }));
        assert!(
            inline_scene
                .validate_with_registry(builder.model_registry())
                .is_empty()
        );
        let inline_refs = builder
            .model_registry()
            .entity_asset_references(&inline_scene.entities[rig_id])
            .unwrap();
        assert!(inline_refs.is_empty());

        // 2. Externalized scene validates and declares AssetKind::RigClips.
        let mut external_scene = make_scene(json!({
            "autoplay": "idle",
            "clips_asset": asset_id,
        }));
        assert!(
            external_scene
                .validate_with_registry(builder.model_registry())
                .is_empty()
        );
        let refs = builder
            .model_registry()
            .entity_asset_references(&external_scene.entities[rig_id])
            .unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].kind, engine_model::AssetKind::RigClips);
        assert_eq!(refs[0].field, "/clips_asset");
        assert_eq!(refs[0].asset_id, asset_id);

        // 3. Explicit empty "clips": {} must still fail validation even when clips_asset is set.
        let explicit_empty = make_scene(json!({
            "autoplay": null,
            "clips_asset": asset_id,
            "clips": {},
        }));
        assert!(
            !explicit_empty
                .validate_with_registry(builder.model_registry())
                .is_empty()
        );

        // 4. Unhydrated externalized rig must fail cleanly if built for runtime playback.
        assert!(
            make_builder()
                .build(external_scene.clone(), 1)
                .err()
                .unwrap()
                .contains("hydrated")
        );

        // 5. Tampered bytes fail SHA-256 content check.
        let mut tampered = external_scene.clone();
        assert!(
            hydrate_scene_rig_clips(&mut tampered, |_| Ok::<_, String>(b"{}".to_vec()))
                .unwrap_err()
                .contains("hash mismatch")
        );

        // 6. Hydrating loads clips, preserves clips_asset, validates, and plays cleanly.
        assert!(
            hydrate_scene_rig_clips(&mut external_scene, |id| {
                assert_eq!(id, asset_id);
                Ok::<_, String>(asset_bytes.clone())
            })
            .unwrap()
        );
        assert!(
            external_scene
                .validate_with_registry(builder.model_registry())
                .is_empty()
        );
        let mut engine = make_builder().build(external_scene, 1).unwrap();
        engine.step(Default::default()).unwrap();
        let state = engine.world().get::<RigState>(rig_id).unwrap();
        assert_eq!(state.clip.as_deref(), Some("idle"));
        assert!(state.playing);
    }
}
