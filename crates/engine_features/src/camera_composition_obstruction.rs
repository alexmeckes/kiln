//! Shared, saved presentation contract for the optional final physics camera bridge.
//! Requested composition remains separate from these historical query receipts.
use crate::FollowCameraView;
use engine_core::EngineWorld;
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const CAMERA_COMPOSITION_OBSTRUCTION: &str = "engine.camera_composition_obstruction@1";
pub const MAX_CAMERA_COMPOSITION_OBSTRUCTION_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraCompositionObstructionConfig {
    pub radius: f32,
    pub margin: f32,
    pub min_distance: f32,
    /// Historical UUID exclusions, including absent entities; never live bindings.
    pub exclude: Vec<String>,
    /// Maximum outward distance recovery per positive gameplay sample.
    pub recovery_per_tick: f32,
}
impl Default for CameraCompositionObstructionConfig {
    fn default() -> Self {
        Self {
            radius: 0.2,
            margin: 0.03,
            min_distance: 0.05,
            exclude: vec![],
            recovery_per_tick: 0.2,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraCompositionObstructionHit {
    pub entity_id: String,
    pub distance: f32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub started_overlapping: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraCompositionObstructionReceipt {
    pub sampled_config: CameraCompositionObstructionConfig,
    pub requested_view: FollowCameraView,
    pub resolved_view: FollowCameraView,
    pub requested_eye: [f32; 3],
    pub resolved_eye: [f32; 3],
    /// None on initial sampling, cuts, projection changes or policy changes.
    pub previous_eye: Option<[f32; 3]>,
    /// Candidate passed to the temporal sweep, before its correction.
    pub temporal_candidate_eye: Option<[f32; 3]>,
    pub cut: u64,
    pub sightline_hit: Option<CameraCompositionObstructionHit>,
    pub temporal_hit: Option<CameraCompositionObstructionHit>,
    pub minimum_limited: bool,
    pub recovery_limited: bool,
    /// Final verification could not establish the respective clear segment.
    pub sightline_unresolved: bool,
    pub temporal_unresolved: bool,
    /// Eye overlaps, in stable UUID order; at most 64 retained.
    pub unresolved_overlaps: Vec<String>,
    pub overlap_count: usize,
    pub overlaps_truncated: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraCompositionObstructionState {
    /// Pending policy. Changing it never rewrites a completed receipt.
    pub config: Option<CameraCompositionObstructionConfig>,
    pub receipt: Option<CameraCompositionObstructionReceipt>,
}
/// Enable/change/disable the final bridge. Effects settle on its next positive
/// gameplay sample. Install PhysicsCameraCompositionPlugin first.
pub fn configure_camera_composition_obstruction(
    world: &mut EngineWorld,
    config: Option<CameraCompositionObstructionConfig>,
) -> Result<(), String> {
    if let Some(config) = &config {
        validate_config(config)?;
    }
    if config.is_some() && world.iter::<engine_core::Camera2d>().next().is_some() {
        return Err("Final camera obstruction supports follow cameras only".into());
    }
    let mut candidate = world
        .resource::<CameraCompositionObstructionState>()
        .ok_or("PhysicsCameraCompositionPlugin required")?
        .clone();
    candidate.config = config;
    validate_camera_composition_obstruction_state(&candidate)?;
    *world
        .resource_mut::<CameraCompositionObstructionState>()
        .unwrap() = candidate;
    Ok(())
}
pub fn camera_composition_obstruction_observation(
    world: &EngineWorld,
) -> Option<&CameraCompositionObstructionState> {
    world.resource()
}
pub fn camera_composition_obstruction_active(world: &EngineWorld) -> bool {
    world
        .resource::<CameraCompositionObstructionState>()
        .is_some_and(|s| s.receipt.is_some())
}
pub fn resolved_composed_camera_view(world: &EngineWorld) -> Option<&FollowCameraView> {
    Some(
        &world
            .resource::<CameraCompositionObstructionState>()?
            .receipt
            .as_ref()?
            .resolved_view,
    )
}
/// Match the native/browser follow camera orbit convention.
pub fn camera_view_eye(view: &FollowCameraView) -> [f32; 3] {
    (Vec3::from_array(view.target)
        + (Quat::from_rotation_y(view.yaw) * Quat::from_rotation_x(-view.pitch) * Vec3::Z)
            * view.distance)
        .to_array()
}
fn validate_config(c: &CameraCompositionObstructionConfig) -> Result<(), String> {
    if !c.radius.is_finite()
        || !(0.001..=10.).contains(&c.radius)
        || !c.margin.is_finite()
        || !(0.001..=10.).contains(&c.margin)
        || !c.min_distance.is_finite()
        || !(0.001..=500.).contains(&c.min_distance)
        || !c.recovery_per_tick.is_finite()
        || !(0.001..=500.).contains(&c.recovery_per_tick)
        || c.exclude.len() > 64
        || c.exclude
            .iter()
            .any(|id| uuid::Uuid::parse_str(id).is_err())
        || c.exclude.iter().collect::<BTreeSet<_>>().len() != c.exclude.len()
    {
        return Err("Invalid final camera obstruction configuration".into());
    }
    Ok(())
}
fn point_valid(p: [f32; 3]) -> bool {
    p.iter().all(|v| v.is_finite() && v.abs() <= 100000.)
}
/// Validate saved historical observations without querying current physics or
/// sampling providers. Exposed for the bridge's registered resource validator.
pub fn validate_camera_composition_obstruction_state(
    s: &CameraCompositionObstructionState,
) -> Result<(), String> {
    if serde_json::to_vec(s).map_err(|e| e.to_string())?.len()
        > MAX_CAMERA_COMPOSITION_OBSTRUCTION_BYTES
    {
        return Err("Final camera obstruction byte capacity exceeded".into());
    }
    if let Some(c) = &s.config {
        validate_config(c)?;
    }
    if let Some(r) = &s.receipt {
        validate_config(&r.sampled_config)?;
        crate::camera_composition::view_valid(&r.requested_view)?;
        crate::camera_composition::view_valid(&r.resolved_view)?;
        let requested = camera_view_eye(&r.requested_view);
        let resolved = camera_view_eye(&r.resolved_view);
        if !point_valid(r.requested_eye)
            || !point_valid(r.resolved_eye)
            || r.previous_eye.is_some_and(|p| !point_valid(p))
            || r.temporal_candidate_eye.is_some_and(|p| !point_valid(p))
            || r.temporal_candidate_eye.is_some() != r.previous_eye.is_some()
            || !point_valid(r.requested_view.target)
            || !point_valid(r.resolved_view.target)
            || r.resolved_view.target != r.requested_view.target
            || requested != r.requested_eye
            || resolved != r.resolved_eye
            || r.cut > 9_007_199_254_740_991
            || r.resolved_view.projection != r.requested_view.projection
            || r.resolved_view.fov_y != r.requested_view.fov_y
            || r.resolved_view.ortho_height != r.requested_view.ortho_height
            || r.resolved_view.near != r.requested_view.near
            || r.resolved_view.far != r.requested_view.far
            || r.unresolved_overlaps.len() > 64
            || r.overlap_count > 2048
            || r.unresolved_overlaps.len() != r.overlap_count.min(64)
            || r.overlaps_truncated != (r.overlap_count > r.unresolved_overlaps.len())
            || r.unresolved_overlaps
                .iter()
                .any(|id| uuid::Uuid::parse_str(id).is_err())
            || r.unresolved_overlaps.windows(2).any(|p| p[0] >= p[1])
            || r.unresolved_overlaps
                .iter()
                .any(|id| r.sampled_config.exclude.contains(id))
            || (r.overlap_count > 0 && !r.sightline_unresolved)
            || r.sightline_hit
                .as_ref()
                .is_some_and(|h| h.started_overlapping && !r.sightline_unresolved)
            || r.temporal_hit
                .as_ref()
                .is_some_and(|h| h.started_overlapping && !r.temporal_unresolved)
            || (r.previous_eye.is_none() && (r.temporal_hit.is_some() || r.temporal_unresolved))
        {
            return Err("Invalid final camera obstruction receipt".into());
        }
        if r.sightline_hit
            .as_ref()
            .is_some_and(|h| h.distance > r.requested_view.distance + 0.0001)
        {
            return Err("Final camera sightline hit exceeds requested segment".into());
        }
        if let (Some(h), Some(from), Some(to)) =
            (&r.temporal_hit, r.previous_eye, r.temporal_candidate_eye)
            && h.distance > (Vec3::from_array(to) - Vec3::from_array(from)).length() + 0.0001
        {
            return Err("Final camera temporal hit exceeds sampled segment".into());
        }
        for h in [&r.sightline_hit, &r.temporal_hit].into_iter().flatten() {
            if uuid::Uuid::parse_str(&h.entity_id).is_err()
                || !h.distance.is_finite()
                || !(0. ..=100000.).contains(&h.distance)
                || h.point
                    .iter()
                    .any(|v| !v.is_finite() || v.abs() > 100001000.)
                || r.sampled_config.exclude.contains(&h.entity_id)
                || (Vec3::from_array(h.normal).length_squared() - 1.).abs() > 0.002
                || h.normal.iter().any(|v| !v.is_finite() || v.abs() > 1.001)
                || h.started_overlapping != (h.distance == 0.)
            {
                return Err("Invalid final camera obstruction hit".into());
            }
        }
    }
    Ok(())
}

/// Reorient a bounded follow view toward its original target from a proposed
/// eye. None explicitly reports placements the follow contract cannot represent.
pub fn camera_view_at_eye(requested: &FollowCameraView, eye: [f32; 3]) -> Option<FollowCameraView> {
    let delta = Vec3::from_array(eye) - Vec3::from_array(requested.target);
    let distance = delta.length();
    if !distance.is_finite() || !(0.001..=500.).contains(&distance) {
        return None;
    }
    let pitch = libm::asinf((delta.y / distance).clamp(-1., 1.));
    if pitch.abs() > 1.5 {
        return None;
    }
    let yaw = libm::atan2f(delta.x, delta.z);
    let mut view = requested.clone();
    view.yaw = yaw;
    view.pitch = pitch;
    view.distance = distance;
    Some(view)
}
