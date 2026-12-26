//! Deterministic hierarchy rigs. Joints drive ordinary local transforms; this is
//! shared timeline playback for rigid parts and skin joints; import and vertex
//! deformation remain separate authoring and rendering responsibilities.
use crate::{AnimationMarker, AnimationProperty, Keyframe};
use bevy_ecs::prelude::Component;
use engine_core::Transform;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod binary;
mod dense;
mod runtime;
mod shared_clips;
mod validation;

#[cfg(test)]
mod tests;

pub use binary::{
    RIG_CLIPS_BINARY_MAGIC, RIG_CLIPS_BINARY_VERSION, RigCompressConfig, RigCompressStats,
    RigEncodeError, SoaJointTrack, SoaRigClip, SoaRigClipsAsset, compress_rig_clips_asset,
    decode_rig_clips_v2, decode_rig_clips_v2_soa, encode_rig_clips_v2,
    encode_rig_clips_v2_with_stats, pack_quat48, reduce_transform_track, unpack_quat48,
};
pub(crate) use shared_clips::CompiledSoaClip;
pub use shared_clips::SharedRigClips;

pub const RIG: &str = "engine.rig@1";
pub const JOINT: &str = "engine.joint@1";
pub const RIG_STATE: &str = "engine.rig_state@1";
pub const RIG_CLIPS_FORMAT: &str = "engine-rig-clips";
pub const RIG_CLIPS_VERSION: u32 = 1;
pub const MAX_RIG_CLIPS_ASSET_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_JOINTS: usize = 256;
pub const MAX_RIG_CLIPS: usize = 256;
pub const MAX_RIG_KEYS: usize = 1024 * 1024;

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    #[serde(default)]
    pub autoplay: Option<String>,
    #[serde(default, skip_serializing_if = "SharedRigClips::is_empty")]
    pub clips: SharedRigClips,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clips_asset: Option<String>,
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
    #[serde(default)]
    pub markers: Vec<AnimationMarker>,
    pub tracks: Vec<JointTrack>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointTrack {
    pub joint: String,
    pub keys: Vec<Keyframe>,
    pub property: AnimationProperty,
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

pub(crate) type RigJoints = BTreeMap<String, (String, Transform)>;

#[cfg(test)]
pub(crate) use dense::sample_clip_poses_from_joints;
pub(crate) use dense::{
    DenseJoint, DenseRigTable, DenseRigView, SoaPoseBuffer, apply_clip_tracks_bound_soa,
    apply_clip_tracks_into_soa_dense, apply_clip_tracks_into_soa_names, blend_pose, joints,
    joints_by_rig, return_dense_rig_table, take_dense_rig_table, take_dense_rig_table_read,
    validate_rig_with_dense, validate_soa_pose_slices,
};
pub(crate) use runtime::{PendingRigStart, initialize, start_parallel, update, update_parallel};
pub use runtime::{
    initialize_rig, pause_rig, play_rig, restart_rig, resume_rig, sample_rig, seek_rig,
};
pub use validation::{
    hydrate_scene_rig_clips, parse_rig_clips_asset, rig_has_unhydrated_clips, validate_joint,
    validate_rig, validate_rig_clips, validate_rig_state,
};
pub(crate) use validation::{
    register, rig_raw_clips_explicitly_empty, validate_pose, validate_world, validation_joint,
    validation_rig,
};
