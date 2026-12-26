//! Validation, external clip-bank hydration, component registration, and world/scene checks for rigs.
use super::dense::{
    DenseRigTable, RigEvalTarget, evaluate_rig_poses_dense, return_dense_rig_table,
    take_dense_rig_table,
};
use super::{
    JOINT, Joint, MAX_JOINTS, MAX_RIG_CLIPS, MAX_RIG_CLIPS_ASSET_BYTES, MAX_RIG_KEYS, RIG,
    RIG_CLIPS_FORMAT, RIG_CLIPS_VERSION, RIG_STATE, Rig, RigClip, RigClipsAsset, RigState,
};
use crate::AnimationProperty;
use engine_core::{EngineBuilder, EngineWorld, Transform};
use engine_model::{Diagnostic, ValidationContext};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const SAFE_WIRE_F32_LIMIT: f32 = 9_007_199_254_740_992.0_f32;
const SAFE_WIRE_U64_LIMIT: u64 = 9_007_199_254_740_991;

std::thread_local! {
    static RIG_VALIDATE_TRACK_INDICES: std::cell::RefCell<Vec<usize>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[inline]
pub(super) fn valid_name(name: &str) -> bool {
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
    if clips.is_empty() || clips.len() > MAX_RIG_CLIPS {
        return Err(format!(
            "A rig requires 1..={MAX_RIG_CLIPS} named clips (got {})",
            clips.len()
        ));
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
                    return Err(format!(
                        "Rig exceeds {MAX_RIG_KEYS} authored keyframes (got {total_keys})"
                    ));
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
    if bytes.starts_with(super::binary::RIG_CLIPS_BINARY_MAGIC) {
        return super::binary::decode_rig_clips_v2(bytes);
    }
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
            return Err(format!("A rig requires 1..={MAX_RIG_CLIPS} named clips"));
        }
        if rig.autoplay.as_ref().is_some_and(|name| !valid_name(name)) {
            return Err("Autoplay must name a valid rig clip".into());
        }
        return Ok(());
    }
    rig.clips.validate_cached()?;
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
    registry.declare_builtin_scene_validator_watch(
        "engine.rig.scene@1",
        &[RIG, JOINT],
        &[],
        false,
        true,
    )?;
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
pub(super) fn runtime_eligible(rig: &Rig) -> bool {
    rig.clips.runtime_eligible_cached()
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
    let mut packed_rig_joints: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut legacy_rig_count = 0usize;
    let mut packed_rig_count = 0usize;
    for &id in rigs.keys() {
        let entity = &scene.entities[id];
        if entity.components.contains_key(crate::SKELETON_POSE) {
            packed_rig_count += 1;
            if let Some(live) =
                context.runtime_component::<crate::SkeletonPose>(id, crate::SKELETON_POSE)
            {
                packed_rig_joints.insert(id, live.joint_names.iter().cloned().collect());
            } else if let Ok(Some(decoded)) =
                context.decode::<crate::SkeletonPose>(id, crate::SKELETON_POSE)
            {
                packed_rig_joints.insert(id, decoded.joint_names.iter().cloned().collect());
            }
        } else {
            legacy_rig_count += 1;
        }
    }
    if legacy_rig_count > 32 {
        errors.push(Diagnostic::new(
            "rig_capacity",
            "/entities",
            "At most 32 rigs per scene",
        ));
    }
    if packed_rig_count > crate::MAX_PACKED_RIGS_PER_SCENE {
        errors.push(Diagnostic::new(
            "rig_capacity",
            "/entities",
            format!(
                "At most {} packed SkeletonPose rigs per scene",
                crate::MAX_PACKED_RIGS_PER_SCENE
            ),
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
                format!("A rig requires 1..={MAX_RIG_CLIPS} named clips"),
            ));
        }
        let names = joint_names.get(id);
        let packed_names = packed_rig_joints.get(id);
        let has_joint_name = |joint: &str| {
            packed_names.is_some_and(|set| set.contains(joint))
                || names.is_some_and(|set| set.contains(joint))
        };
        let all_present = rig
            .clips
            .track_joints_cached()
            .iter()
            .all(|joint| has_joint_name(joint.as_str()));
        if !all_present {
            for clip in rig.clips.values() {
                for track in &clip.tracks {
                    if !has_joint_name(track.joint.as_str()) {
                        errors.push(Diagnostic::new(
                            "rig_track_target",
                            format!("/entities/{id}/components/{RIG}"),
                            format!("Missing joint {}", track.joint),
                        ));
                    }
                }
            }
        }
    }
    errors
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
                let dense = table.rig_view_for_handle(handle);
                if let Some(blend) = &state.blend
                    && !dense
                        .joints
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
                    let mut pose_vec = Vec::with_capacity(dense.joints.len());
                    let target = RigEvalTarget {
                        clip_name: state.clip.as_deref(),
                        clip_idx,
                        position_ticks: state.position_ticks,
                        blend: state
                            .blend
                            .as_ref()
                            .map(|b| (b, b.elapsed_ticks, b.duration_ticks)),
                    };
                    evaluate_rig_poses_dense(rig, target, dense, &mut pose_vec, true)?;
                    let mut poses: BTreeMap<String, Transform> = dense
                        .joints
                        .iter()
                        .zip(pose_vec)
                        .map(|(j, p)| (j.name.to_string(), p))
                        .collect();
                    crate::ik::validate_sample(world, id, &mut poses)?;
                    for (joint, (_, pose)) in dense.joints.iter().zip(poses) {
                        if joint.materialized
                            && world.get_by_handle::<Transform>(joint.handle) != Some(&pose)
                        {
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
