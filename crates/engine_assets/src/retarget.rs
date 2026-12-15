//! Explicit local-rest transfer with optional reviewed anatomical frame calibration.
//! Skins, contacts and world trajectories remain independent.
use crate::{
    AnimationClip, AssetNode, CharacterAsset, Diagnostic, NodeTransform, TransformProperty,
    TransformTrack,
};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_RETARGET_NODES: usize = 128;
pub const MAX_RETARGET_SAMPLES: usize = 131_072;
pub const MAX_RETARGET_DIAGNOSTICS: usize = 256;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum TranslationPolicy {
    /// Preserve target rest offsets, including root translation.
    Rest,
    /// Copy source-parent-space translation offsets with a declared unit scale.
    ScaledDelta { scale: f32 },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetargetMapping {
    pub source_node: usize,
    pub target_node: usize,
    #[serde(default)]
    pub translation: Option<TranslationPolicy>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetargetClipSelection {
    /// Exact source clip name; null explicitly creates a target-rest clip.
    #[serde(deserialize_with = "required_source")]
    pub source: Option<String>,
    #[serde(default)]
    pub looped: bool,
}
fn required_source<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    // Without this field deserializer serde treats an absent Option as None,
    // losing the authored distinction between omitted and explicit rest clips.
    Option::<String>::deserialize(deserializer)
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetargetRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calibration: Vec<crate::AnatomicalCalibration>,
    pub mapping: Vec<RetargetMapping>,
    pub translation: TranslationPolicy,
    pub clips: BTreeMap<String, RetargetClipSelection>,
}
/// Lightweight owned source. Consuming a decoded asset drops geometry/textures
/// before the caller parses the target, avoiding two full decoded assets at once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetargetSource {
    pub nodes: Vec<AssetNode>,
    pub clips: Vec<AnimationClip>,
}
impl From<CharacterAsset> for RetargetSource {
    fn from(asset: CharacterAsset) -> Self {
        Self {
            nodes: asset.nodes,
            clips: asset.clips,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetargetedClip {
    pub clip: AnimationClip,
    pub source: Option<String>,
    pub looped: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetargetResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calibration: Vec<crate::ResolvedCalibration>,
    pub tick_hz: u32,
    /// Sorted by source index; every entry contains its resolved policy.
    pub mapping: Vec<RetargetMapping>,
    pub clips: Vec<RetargetedClip>,
    pub baked_samples: usize,
    pub unmapped_target_nodes: Vec<usize>,
    pub diagnostics: Vec<Diagnostic>,
    pub diagnostics_omitted: usize,
}
type Result<T> = std::result::Result<T, Diagnostic>;
#[cold]
#[inline(never)]
fn error(code: &str, path: &str, message: &str) -> Diagnostic {
    Diagnostic::new(code, path, message)
}
#[cold]
#[inline(never)]
fn error_path(code: &str, path: String, message: &str) -> Diagnostic {
    Diagnostic::with_path(code, path, message)
}
#[cold]
#[inline(never)]
fn error_owned(code: &str, path: String, message: String) -> Diagnostic {
    Diagnostic::owned(code, path, message)
}
fn name_valid(name: &str) -> bool {
    !name.is_empty() && name.len() <= 96 && !name.chars().any(char::is_control)
}
fn policy_is_valid(policy: &TranslationPolicy) -> bool {
    !matches!(policy, TranslationPolicy::ScaledDelta { scale } if !scale.is_finite() || !(0. ..=1000.).contains(scale))
}
fn policy_valid(policy: &TranslationPolicy, path: impl FnOnce() -> String) -> Result<()> {
    if !policy_is_valid(policy) {
        return Err(error_path(
            "retarget_translation_scale",
            path(),
            "Translation scale must be finite in [0,1000]",
        ));
    }
    Ok(())
}
fn transform_is_valid(value: &NodeTransform) -> bool {
    !(value
        .translation
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 100000.)
        || value
            .scale
            .iter()
            .any(|v| !v.is_finite() || !(0.001..=1000.).contains(v))
        || value.rotation.iter().any(|v| !v.is_finite())
        || (value.rotation.iter().map(|v| v * v).sum::<f32>() - 1.).abs() > 0.0001)
}
fn transform_valid(value: &NodeTransform, path: impl FnOnce() -> String) -> Result<()> {
    if !transform_is_valid(value) {
        return Err(error_path(
            "retarget_transform_bounds",
            path(),
            "Retarget transforms require translation ±100000, positive scale [0.001,1000] and a normalized finite XYZW quaternion",
        ));
    }
    Ok(())
}
pub(crate) fn nodes_valid(nodes: &[AssetNode], path: &str) -> Result<()> {
    if nodes.is_empty() || nodes.len() > MAX_RETARGET_NODES {
        return Err(error(
            "retarget_node_budget",
            path,
            "Retargeting requires 1..128 nodes per skeleton",
        ));
    }
    for (index, node) in nodes.iter().enumerate() {
        if node.index != index || node.parent.is_some_and(|p| p >= nodes.len()) {
            return Err(error_path(
                "retarget_node_identity",
                format!("{path}/{index}"),
                "Node indices must be contiguous source indices and parents must exist",
            ));
        }
        transform_valid(&node.local, || format!("{path}/{index}/local"))?;
        let mut seen = [false; MAX_RETARGET_NODES];
        let mut depth = 0usize;
        let mut ancestor = Some(index);
        while let Some(current) = ancestor {
            depth += 1;
            let duplicate = current < MAX_RETARGET_NODES && seen[current];
            if duplicate || depth > crate::MAX_DEPTH {
                return Err(error_path(
                    "retarget_hierarchy",
                    format!("{path}/{index}/parent"),
                    "Skeleton hierarchy must be acyclic with at most 64 levels",
                ));
            }
            if current < MAX_RETARGET_NODES {
                seen[current] = true;
            }
            ancestor = nodes
                .get(current)
                .ok_or_else(|| error("retarget_node_identity", path, "Parent node does not exist"))?
                .parent;
        }
    }
    Ok(())
}
fn nearest_mapped(nodes: &[AssetNode], node: usize, mapped: &BTreeSet<usize>) -> Option<usize> {
    let mut parent = nodes[node].parent;
    while let Some(index) = parent {
        if mapped.contains(&index) {
            return parent;
        }
        parent = nodes[index].parent;
    }
    None
}
fn canonical(rotation: Quat) -> Quat {
    let q = rotation.normalize();
    if [q.w, q.x, q.y, q.z].into_iter().find(|v| *v != 0.).unwrap() < 0. {
        -q
    } else {
        q
    }
}
fn sample_check(
    value: [f32; 4],
    property: TransformProperty,
) -> Option<(&'static str, &'static str)> {
    if property != TransformProperty::Rotation && value[3] != 0. {
        return Some((
            "retarget_channel_dimensions",
            "XYZ channels require a zero reserved fourth value",
        ));
    }
    let valid = match property {
        TransformProperty::Translation => value[..3]
            .iter()
            .all(|v| v.is_finite() && v.abs() <= 100000.),
        TransformProperty::Scale => value[..3]
            .iter()
            .all(|v| v.is_finite() && (0.001..=1000.).contains(v)),
        TransformProperty::Rotation => {
            value.iter().all(|v| v.is_finite())
                && (value.iter().map(|v| v * v).sum::<f32>() - 1.).abs() <= 0.0001
        }
    };
    if !valid {
        return Some((
            "retarget_transform_bounds",
            "Retarget transforms require translation ±100000, positive scale [0.001,1000] and a normalized finite XYZW quaternion",
        ));
    }
    None
}
fn sample_valid(
    value: [f32; 4],
    property: TransformProperty,
    path: impl FnOnce() -> String,
) -> Result<()> {
    if let Some((code, msg)) = sample_check(value, property) {
        return Err(error_path(code, path(), msg));
    }
    Ok(())
}
enum TrackTransfer {
    TranslationRest([f32; 4]),
    TranslationScaled {
        source_arr: [f32; 3],
        source: Vec3,
        target: Vec3,
        target_out: [f32; 4],
        scale: f32,
        calibration: Option<(Quat, f32)>,
    },
    Scale {
        source_arr: [f32; 3],
        source: Vec3,
        target: Vec3,
        target_out: [f32; 4],
    },
    RotationCalibrated {
        rest: Quat,
        rest_conj: Quat,
        target_rotation: [f32; 4],
        target_basis: Quat,
        basis_conj: Quat,
    },
    RotationSameRest {
        rest: Quat,
        target_rotation: [f32; 4],
    },
    RotationDirect {
        rest: Quat,
        rest_conj: Quat,
        target_rotation: [f32; 4],
        target_norm: Quat,
    },
}
impl TrackTransfer {
    fn new(
        property: TransformProperty,
        source: &NodeTransform,
        target: &NodeTransform,
        policy: &TranslationPolicy,
        calibration: Option<&crate::ResolvedCalibration>,
    ) -> Self {
        match property {
            TransformProperty::Translation => {
                let t = target.translation;
                let target_out = [t[0], t[1], t[2], 0.];
                match policy {
                    TranslationPolicy::ScaledDelta { scale } if *scale != 0. => {
                        Self::TranslationScaled {
                            source_arr: source.translation,
                            source: Vec3::from_array(source.translation),
                            target: Vec3::from_array(t),
                            target_out,
                            scale: *scale,
                            calibration: calibration.map(|frame| {
                                (
                                    Quat::from_array(frame.parent_rotation_map),
                                    frame.translation_scale,
                                )
                            }),
                        }
                    }
                    _ => Self::TranslationRest(target_out),
                }
            }
            TransformProperty::Scale => {
                let t = target.scale;
                Self::Scale {
                    source_arr: source.scale,
                    source: Vec3::from_array(source.scale),
                    target: Vec3::from_array(t),
                    target_out: [t[0], t[1], t[2], 0.],
                }
            }
            TransformProperty::Rotation => {
                let rest = canonical(Quat::from_array(source.rotation));
                if let Some(frame) = calibration {
                    let basis = Quat::from_array(frame.local_rotation_map);
                    Self::RotationCalibrated {
                        rest,
                        rest_conj: rest.conjugate(),
                        target_rotation: target.rotation,
                        target_basis: Quat::from_array(target.rotation).normalize() * basis,
                        basis_conj: basis.conjugate(),
                    }
                } else if source.rotation == target.rotation {
                    Self::RotationSameRest {
                        rest,
                        target_rotation: target.rotation,
                    }
                } else {
                    Self::RotationDirect {
                        rest,
                        rest_conj: rest.conjugate(),
                        target_rotation: target.rotation,
                        target_norm: Quat::from_array(target.rotation).normalize(),
                    }
                }
            }
        }
    }
    #[inline]
    fn apply(&self, value: [f32; 4]) -> [f32; 4] {
        match self {
            Self::TranslationRest(out) => *out,
            Self::TranslationScaled {
                source_arr,
                source,
                target,
                target_out,
                scale,
                calibration,
            } => {
                let xyz_arr = [value[0], value[1], value[2]];
                if xyz_arr == *source_arr {
                    *target_out
                } else {
                    let delta = Vec3::from_array(xyz_arr) - *source;
                    let delta = if let Some((rot, trans_scale)) = *calibration {
                        rot * delta * trans_scale
                    } else {
                        delta
                    };
                    let result = *target + delta * *scale;
                    [result.x, result.y, result.z, 0.]
                }
            }
            Self::Scale {
                source_arr,
                source,
                target,
                target_out,
            } => {
                let xyz_arr = [value[0], value[1], value[2]];
                if xyz_arr == *source_arr {
                    *target_out
                } else {
                    let result = *target * (Vec3::from_array(xyz_arr) / *source);
                    [result.x, result.y, result.z, 0.]
                }
            }
            Self::RotationCalibrated {
                rest,
                rest_conj,
                target_rotation,
                target_basis,
                basis_conj,
            } => {
                let sampled = canonical(Quat::from_array(value));
                if sampled == *rest {
                    *target_rotation
                } else {
                    canonical(*target_basis * (*rest_conj * sampled) * *basis_conj).to_array()
                }
            }
            Self::RotationSameRest {
                rest,
                target_rotation,
            } => {
                let sampled = canonical(Quat::from_array(value));
                if sampled == *rest {
                    *target_rotation
                } else {
                    value
                }
            }
            Self::RotationDirect {
                rest,
                rest_conj,
                target_rotation,
                target_norm,
            } => {
                let sampled = canonical(Quat::from_array(value));
                if sampled == *rest {
                    *target_rotation
                } else {
                    canonical(*target_norm * (*rest_conj * sampled)).to_array()
                }
            }
        }
    }
}
impl RetargetSource {
    /// Produce ordinary target-index animation tracks. Only mapped source tracks
    /// transfer; all other target channels stay at the target's authored rest.
    pub fn retarget(
        &self,
        target: &[AssetNode],
        request: &RetargetRequest,
    ) -> std::result::Result<RetargetResult, Vec<Diagnostic>> {
        retarget(self, target, request).map_err(|error| vec![error])
    }
}
fn retarget(
    source: &RetargetSource,
    target: &[AssetNode],
    request: &RetargetRequest,
) -> Result<RetargetResult> {
    nodes_valid(&source.nodes, "/source/nodes")?;
    nodes_valid(target, "/target/nodes")?;
    policy_valid(&request.translation, || "/translation".into())?;
    if request.mapping.is_empty() || request.mapping.len() > MAX_RETARGET_NODES {
        return Err(error(
            "retarget_mapping_budget",
            "/mapping",
            "Explicit mapping requires 1..128 entries",
        ));
    }
    if request.clips.is_empty()
        || request.clips.len() > crate::MAX_CLIPS
        || source.clips.len() > crate::MAX_CLIPS
    {
        return Err(error(
            "retarget_clip_budget",
            "/clips",
            "Select 1..32 explicit clip aliases",
        ));
    }
    let mut mapping = BTreeMap::new();
    let mut targets = BTreeSet::new();
    for (index, entry) in request.mapping.iter().enumerate() {
        if entry.source_node >= source.nodes.len() || entry.target_node >= target.len() {
            return Err(Diagnostic::indexed(
                "retarget_missing_node",
                "mapping",
                index,
                "Mapping indices must exist in the inspected source and target",
            ));
        }
        if mapping.contains_key(&entry.source_node) || !targets.insert(entry.target_node) {
            return Err(Diagnostic::indexed(
                "retarget_duplicate_mapping",
                "mapping",
                index,
                "Each source and target node may appear only once",
            ));
        }
        let mut resolved = entry.clone();
        let policy = entry.translation.as_ref().unwrap_or(&request.translation);
        policy_valid(policy, || format!("/mapping/{index}/translation"))?;
        resolved.translation = Some(policy.clone());
        mapping.insert(entry.source_node, resolved);
    }
    let sources = mapping.keys().copied().collect();
    for (source_node, entry) in &mapping {
        let source_parent = nearest_mapped(&source.nodes, *source_node, &sources);
        let target_parent = nearest_mapped(target, entry.target_node, &targets);
        if source_parent.map(|parent| mapping[&parent].target_node) != target_parent {
            return Err(Diagnostic::indexed(
                "retarget_mapping_hierarchy",
                "mapping",
                request
                    .mapping
                    .iter()
                    .position(|entry| entry.source_node == *source_node)
                    .unwrap(),
                "Nearest mapped ancestors must correspond; mapping cannot swap parent/child authority",
            ));
        }
    }
    let calibration =
        crate::retarget_anatomy::resolve(&source.nodes, target, &mapping, &request.calibration)?;
    let source_clips: BTreeMap<_, _> = source
        .clips
        .iter()
        .map(|clip| (clip.name.as_str(), clip))
        .collect();
    if source_clips.len() != source.clips.len() {
        return Err(error(
            "retarget_duplicate_clip",
            "/source/clips",
            "Source clip names must be unique",
        ));
    }
    // Validate and budget all selected data before allocating any baked output.
    let mut count = 0usize;
    let mut diagnostics = Vec::new();
    let mut omitted = 0;
    let mut warn = |diagnostic| {
        if diagnostics.len() < MAX_RETARGET_DIAGNOSTICS {
            diagnostics.push(diagnostic);
        } else {
            omitted += 1;
        }
    };
    for (alias, selection) in &request.clips {
        if !name_valid(alias) {
            return Err(error(
                "retarget_clip_alias",
                "/clips",
                "Clip aliases must be nonempty bounded names",
            ));
        }
        let Some(name) = &selection.source else {
            count += 61;
            continue;
        };
        if !name_valid(name) {
            return Err(error(
                "retarget_clip_source",
                "/clips",
                "Source clip names must be nonempty bounded names",
            ));
        }
        let clip = source_clips.get(name.as_str()).ok_or_else(|| {
            let alias_path = alias.replace('~', "~0").replace('/', "~1");
            error_owned(
                "retarget_missing_clip",
                format!("/clips/{alias_path}/source"),
                format!("No source clip named {name}"),
            )
        })?;
        if clip.duration_ticks == 0
            || clip.duration_ticks > crate::MAX_CLIP_TICKS
            || clip.tracks.is_empty()
            || clip.tracks.len() > MAX_RETARGET_NODES * 3
        {
            return Err(error_path(
                "retarget_clip_bounds",
                format!("/source/clips/{}", clip.index),
                "Invalid source clip duration or track count",
            ));
        }
        let mut channels = BTreeSet::new();
        let mut transferred = 0;
        for (index, track) in clip.tracks.iter().enumerate() {
            if track.node >= source.nodes.len()
                || !channels.insert((track.node, track.property))
                || track.samples.len() != clip.duration_ticks as usize + 1
            {
                return Err(error_path(
                    "retarget_channel_shape",
                    format!("/source/clips/{}/tracks/{index}", clip.index),
                    "Tracks require unique existing node/property targets and one sample for every tick including endpoint",
                ));
            }
            for (tick, value) in track.samples.iter().enumerate() {
                sample_valid(*value, track.property, || {
                    format!("/source/clips/{}/tracks/{index}/samples/{tick}", clip.index)
                })?;
            }
            let Some(entry) = mapping.get(&track.node) else {
                warn(error_owned(
                    "retarget_unmapped_channel",
                    format!("/source/clips/{}/tracks/{index}", clip.index),
                    format!(
                        "Source node {} has no explicit target; channel is omitted",
                        track.node
                    ),
                ));
                continue;
            };
            if track.property == TransformProperty::Translation
                && matches!(entry.translation, Some(TranslationPolicy::Rest))
            {
                warn(error_path(
                    "retarget_translation_held",
                    format!("/source/clips/{}/tracks/{index}", clip.index),
                    "Translation policy holds target rest; source translation channel is omitted",
                ));
                continue;
            }
            transferred += track.samples.len();
        }
        count = count
            .checked_add(if transferred == 0 {
                clip.duration_ticks as usize + 1
            } else {
                transferred
            })
            .ok_or_else(|| {
                error(
                    "retarget_sample_budget",
                    "/clips",
                    "Output sample count overflow",
                )
            })?;
        if count > MAX_RETARGET_SAMPLES {
            return Err(Diagnostic::with_message(
                "retarget_sample_budget",
                "/clips",
                format!("Baked output needs {count} samples; maximum is {MAX_RETARGET_SAMPLES}"),
            ));
        }
    }
    if count > MAX_RETARGET_SAMPLES {
        return Err(error(
            "retarget_sample_budget",
            "/clips",
            "Output sample budget exceeded",
        ));
    }
    let mut clips = Vec::new();
    for (index, (alias, selection)) in request.clips.iter().enumerate() {
        let alias_path = alias.replace('~', "~0").replace('/', "~1");
        let source_clip = selection
            .source
            .as_ref()
            .map(|name| source_clips[name.as_str()]);
        let duration = source_clip.map_or(60, |clip| clip.duration_ticks);
        let mut tracks = Vec::new();
        if let Some(clip) = source_clip {
            for track in &clip.tracks {
                let Some(entry) = mapping.get(&track.node) else {
                    continue;
                };
                let policy = entry.translation.as_ref().unwrap();
                if track.property == TransformProperty::Translation
                    && matches!(policy, TranslationPolicy::Rest)
                {
                    continue;
                }
                let transfer = TrackTransfer::new(
                    track.property,
                    &source.nodes[track.node].local,
                    &target[entry.target_node].local,
                    policy,
                    calibration.get(&track.node),
                );
                let mut samples = Vec::with_capacity(track.samples.len());
                for (tick, value) in track.samples.iter().enumerate() {
                    let value = transfer.apply(*value);
                    sample_valid(value, track.property, || {
                        format!(
                            "/clips/{alias_path}/nodes/{}/samples/{tick}",
                            entry.target_node
                        )
                    })?;
                    samples.push(value);
                }
                tracks.push(TransformTrack {
                    node: entry.target_node,
                    property: track.property,
                    samples,
                });
            }
        }
        if tracks.is_empty() {
            let node = mapping.values().next().unwrap().target_node;
            let [x, y, z] = target[node].local.translation;
            tracks.push(TransformTrack {
                node,
                property: TransformProperty::Translation,
                samples: vec![[x, y, z, 0.]; duration as usize + 1],
            });
        }
        tracks.sort_by_key(|track| (track.node, track.property));
        clips.push(RetargetedClip {
            clip: AnimationClip {
                morph_tracks: Vec::new(),
                index,
                name: alias.clone(),
                duration_ticks: duration,
                tracks,
            },
            source: selection.source.clone(),
            looped: selection.looped,
        });
    }
    Ok(RetargetResult {
        calibration: calibration.into_values().collect(),
        tick_hz: crate::SAMPLE_RATE,
        mapping: mapping.into_values().collect(),
        clips,
        baked_samples: count,
        unmapped_target_nodes: (0..target.len()).filter(|n| !targets.contains(n)).collect(),
        diagnostics,
        diagnostics_omitted: omitted,
    })
}
