//! Shared transient desktop/browser presentation. Interpolate local TRS, then compose the full
//! hierarchy; decomposing a world matrix would destroy inherited shear. These
//! samples never enter an Engine snapshot, checkpoint, resource or system.
use crate::network::NetworkOwner;
pub use engine_core::interpolate_sprite_batches;
use engine_core::{Engine, RenderEntity, Skin, SpriteBatches2d, SpriteSkin2d, Transform};
use engine_features::{FollowCamera, FollowCameraView, Joint, follow_camera_view};
use glam::{Mat4, Quat, Vec3};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

pub type PresentationMatrices = BTreeMap<String, Mat4>;

/// Build [`PresentationMatrices`] from column-major 4x4 float arrays without requiring
/// callers in downstream crates to depend on `glam` directly.
pub fn presentation_matrices_from_cols(
    iter: impl IntoIterator<Item = (String, [[f32; 4]; 4])>,
) -> PresentationMatrices {
    iter.into_iter()
        .map(|(id, cols)| (id, Mat4::from_cols_array_2d(&cols)))
        .collect()
}
/// One read-only pose sample; optional matrices let world UI reuse the renderer's bracket.
pub struct PresentationSample {
    pub entities: Vec<RenderEntity>,
    pub matrices: Option<PresentationMatrices>,
}

#[derive(Clone)]
struct LocalPose {
    generation: u64,
    transform_present: bool,
    version: u64,
    parent: Option<String>,
    transform: Transform,
}

/// Compact sorted pose table replacing per-tick `BTreeMap` node allocations.
/// Reuses its `Vec` allocation across ticks via `PoseFrame::capture_into`.
#[derive(Clone, Default)]
struct SortedPoses(Vec<(String, LocalPose)>);

impl SortedPoses {
    #[inline]
    fn len(&self) -> usize {
        self.0.len()
    }
    fn clear(&mut self) {
        self.0.clear();
    }
    fn reserve(&mut self, additional: usize) {
        self.0.reserve(additional);
    }
    fn push(&mut self, id: String, pose: LocalPose) {
        self.0.push((id, pose));
    }
    fn ensure_sorted(&mut self) {
        if !self.0.windows(2).all(|pair| pair[0].0 <= pair[1].0) {
            self.0.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        }
    }
    #[inline]
    fn slice(&self) -> &[(String, LocalPose)] {
        &self.0
    }
    #[inline]
    fn index_of(&self, id: &str) -> Option<usize> {
        self.0
            .binary_search_by(|(key, _)| key.as_str().cmp(id))
            .ok()
    }
    #[inline]
    fn index_of_hinted(&self, id: &str, hint: usize) -> Option<usize> {
        if let Some((key, _)) = self.0.get(hint)
            && key == id
        {
            return Some(hint);
        }
        self.index_of(id)
    }
    #[inline]
    fn get(&self, id: &str) -> Option<&LocalPose> {
        self.index_of(id).map(|idx| &self.0[idx].1)
    }
    #[inline]
    fn get_hinted(&self, id: &str, hint: usize) -> Option<&LocalPose> {
        self.index_of_hinted(id, hint).map(|idx| &self.0[idx].1)
    }
    #[cfg(test)]
    fn get_mut(&mut self, id: &str) -> Option<&mut LocalPose> {
        self.index_of(id).map(|idx| &mut self.0[idx].1)
    }
    #[cfg(test)]
    fn capacity(&self) -> usize {
        self.0.capacity()
    }
    #[cfg(test)]
    fn as_ptr(&self) -> *const (String, LocalPose) {
        self.0.as_ptr()
    }
    #[cfg(test)]
    fn remove(&mut self, id: &str) -> Option<LocalPose> {
        self.index_of(id).map(|idx| self.0.remove(idx).1)
    }
}

impl std::ops::Index<&str> for SortedPoses {
    type Output = LocalPose;
    fn index(&self, id: &str) -> &Self::Output {
        self.get(id).expect("pose key present")
    }
}

impl<'a> IntoIterator for &'a mut SortedPoses {
    type Item = (&'a String, &'a mut LocalPose);
    type IntoIter = std::iter::Map<
        std::slice::IterMut<'a, (String, LocalPose)>,
        fn(&'a mut (String, LocalPose)) -> (&'a String, &'a mut LocalPose),
    >;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter_mut().map(|(id, pose)| (&*id, pose))
    }
}

impl FromIterator<(String, LocalPose)> for SortedPoses {
    fn from_iter<T: IntoIterator<Item = (String, LocalPose)>>(iter: T) -> Self {
        let mut table = Self(iter.into_iter().collect());
        table.ensure_sorted();
        table
    }
}

/// Platforms within this distance (meters, beyond the platform's own bounding radius)
/// of any locally owned entity share the local predicted presentation timeline so
/// riders and nearby platforms draw at one synchronized moment.
const NEARBY_PLATFORM_RADIUS_M: f32 = 64.0;

#[derive(Clone, Debug, PartialEq)]
struct RideBinding {
    platform: String,
    /// Capsule center-to-foot offset in world meters (`[0, 0, 0]` for non-capsule riders).
    foot_offset: [f32; 3],
    /// Upright world-Y physics characters pivot about their foot and inherit only the
    /// platform's world-Y heading twist so pitching/rolling decks never tilt the capsule.
    upright: bool,
}

#[derive(Clone, Default)]
struct PoseFrame {
    tick: u64,
    epoch: u64,
    reset_epoch: u64,
    joint_owners: BTreeMap<String, Joint>,
    camera_target: Option<String>,
    poses: SortedPoses,
    joints: BTreeMap<String, Vec<String>>,
    sprite_skins: BTreeMap<String, SpriteSkin2d>,
    sprite_batches: Option<Arc<SpriteBatches2d>>,
    owners: BTreeMap<String, String>,
    rides: BTreeMap<String, RideBinding>,
    platforms: BTreeSet<String>,
    camera_id: Option<String>,
    camera_override: bool,
    camera_protected: bool,
    camera_cut: u64,
    camera: Option<FollowCameraView>,
}

impl PoseFrame {
    fn capture(engine: &Engine, previous_batches: Option<&Arc<SpriteBatches2d>>) -> Self {
        let mut frame = Self::default();
        frame.capture_into(engine, previous_batches);
        frame
    }

    fn capture_into(&mut self, engine: &Engine, previous_batches: Option<&Arc<SpriteBatches2d>>) {
        let world = engine.world();
        let ids = world.ids();
        self.poses.clear();
        self.poses.reserve(ids.len());
        for id in ids {
            let pose = if let Some(view) = world.entity_view(&id) {
                let transform = view.get::<Transform>();
                LocalPose {
                    generation: view.generation(),
                    transform_present: transform.is_some(),
                    version: world.presentation_entity_version(&id).unwrap_or(0),
                    parent: view.parent().map(str::to_owned),
                    transform: transform.cloned().unwrap_or_default(),
                }
            } else {
                LocalPose {
                    generation: 0,
                    transform_present: false,
                    version: 0,
                    parent: None,
                    transform: Transform::default(),
                }
            };
            self.poses.push(id, pose);
        }
        self.poses.ensure_sorted();

        if !self.joints.is_empty() {
            self.joints.clear();
        }
        if world.has_component_type::<Skin>() {
            for (id, skin) in world.iter::<Skin>() {
                self.joints.insert(id.to_owned(), skin.joints.clone());
            }
        }

        let (camera_id, camera_target) = if world.has_component_type::<FollowCamera>() {
            match world
                .iter::<FollowCamera>()
                .find(|(_, camera)| camera.enabled)
            {
                Some((id, camera)) => (Some(id.to_owned()), Some(camera.target.clone())),
                None => (None, None),
            }
        } else {
            (None, None)
        };

        self.tick = engine.tick();
        self.epoch = world.presentation_epoch();
        self.reset_epoch = world.presentation_reset_epoch();

        if !self.joint_owners.is_empty() {
            self.joint_owners.clear();
        }
        if world.has_component_type::<Joint>() {
            for (id, joint) in world.iter::<Joint>() {
                self.joint_owners.insert(id.to_owned(), joint.clone());
            }
        }

        self.camera_target = camera_target;

        if !self.sprite_skins.is_empty() {
            self.sprite_skins.clear();
        }
        if world.has_component_type::<SpriteSkin2d>() {
            for (id, skin) in world.iter::<SpriteSkin2d>() {
                self.sprite_skins.insert(id.to_owned(), skin.clone());
            }
        }

        self.sprite_batches = world.sprite_batches().map(|live| {
            if let Some(prev) = previous_batches
                && prev.as_ref() == live
            {
                Arc::clone(prev)
            } else {
                Arc::new(live.clone())
            }
        });

        if !self.owners.is_empty() {
            self.owners.clear();
        }
        if world.has_component_type::<NetworkOwner>() {
            for (id, owner) in world.iter::<NetworkOwner>() {
                self.owners.insert(id.to_owned(), owner.peer.clone());
            }
        }

        if !self.rides.is_empty() {
            self.rides.clear();
        }
        if !self.platforms.is_empty() {
            self.platforms.clear();
        }
        #[cfg(feature = "physics3d")]
        {
            if world.has_component_type::<engine_physics::CharacterPlatform>() {
                for (id, _) in world.iter::<engine_physics::CharacterPlatform>() {
                    self.platforms.insert(id.to_owned());
                }
            }
            if world.has_component_type::<engine_physics::CharacterRide>() {
                for (id, ride) in world.iter::<engine_physics::CharacterRide>() {
                    let Some(att) = &ride.attachment else {
                        continue;
                    };
                    let pid = att.platform.entity_id.as_str();
                    if pid == id || world.parent(id) == Some(pid) {
                        continue;
                    }
                    if world.entity_lifetime(pid).as_ref() != Some(&att.platform) {
                        continue;
                    }
                    let scale = if world.parent(id).is_some() {
                        world.world_transform(id).ok().map_or([1.0; 3], |t| t.scale)
                    } else {
                        self.poses
                            .get(id)
                            .map_or([1.0; 3], |pose| pose.transform.scale)
                    };
                    self.platforms.insert(pid.to_owned());
                    self.rides.insert(
                        id.to_owned(),
                        RideBinding {
                            platform: pid.to_owned(),
                            foot_offset: engine_physics::character_foot_offset(scale),
                            upright: true,
                        },
                    );
                }
            }
            if world.has_component_type::<engine_physics::CharacterMotor>() {
                for (id, motor) in world.iter::<engine_physics::CharacterMotor>() {
                    if self.rides.contains_key(id) || !motor.grounded {
                        continue;
                    }
                    let Some(pid) = motor.support.as_deref() else {
                        continue;
                    };
                    if pid == id || world.parent(id) == Some(pid) || !self.platforms.contains(pid) {
                        continue;
                    }
                    let scale = if world.parent(id).is_some() {
                        world.world_transform(id).ok().map_or([1.0; 3], |t| t.scale)
                    } else {
                        self.poses
                            .get(id)
                            .map_or([1.0; 3], |pose| pose.transform.scale)
                    };
                    self.rides.insert(
                        id.to_owned(),
                        RideBinding {
                            platform: pid.to_owned(),
                            foot_offset: engine_physics::character_foot_offset(scale),
                            upright: true,
                        },
                    );
                }
            }
        }

        self.camera_id = camera_id;
        self.camera_override =
            engine_features::camera_composition_observation(world).is_some_and(|state| {
                state.output.is_some() && (state.active.is_some() || state.blend.is_some())
            });
        self.camera_cut = engine_features::camera_composition_cut(world);
        self.camera_protected = engine_features::camera_composition_obstruction_active(world);
        self.camera = follow_camera_view(world).ok().flatten();
    }

    /// Override views carry their own cut generation because overrides may have
    /// no scene entity or live target. Base views keep the full hierarchy guards.
    fn camera_continuous(&self, other: &Self) -> bool {
        if self.camera_cut != other.camera_cut {
            return false;
        }
        if self.camera_override || other.camera_override {
            return true;
        }
        self.camera_id == other.camera_id
            && self.camera_target == other.camera_target
            && other
                .camera_id
                .as_ref()
                .is_some_and(|id| self.continuous(other, id))
            && other
                .camera_target
                .as_ref()
                .is_some_and(|id| self.continuous(other, id))
    }

    fn compatible(&self, other: &Self) -> bool {
        self.reset_epoch == other.reset_epoch && self.tick.checked_add(1) == Some(other.tick)
    }
    /// Check every ancestor, including lifetime and away-and-back structural edits.
    fn continuous(&self, other: &Self, id: &str) -> bool {
        let mut cursor = Some(id);
        for _ in 0..=other.poses.len() {
            let Some(id) = cursor else {
                return true;
            };
            let (Some(a), Some(b)) = (self.poses.get(id), other.poses.get(id)) else {
                return false;
            };
            if a.transform_present != b.transform_present
                || a.generation != b.generation
                || a.version != b.version
                || a.parent != b.parent
                || self.owners.get(id) != other.owners.get(id)
                || self.joint_owners.get(id) != other.joint_owners.get(id)
            {
                return false;
            }
            if let Some(joint) = other.joint_owners.get(id) {
                let (Some(a), Some(b)) = (self.poses.get(&joint.rig), other.poses.get(&joint.rig))
                else {
                    return false;
                };
                if a.generation != b.generation || a.version != b.version {
                    return false;
                }
            }
            cursor = b.parent.as_deref();
        }
        false
    }
    /// Memoize ancestry decisions into a flat `Vec<u8>` (`2` = continuous, `1` = discontinuous)
    /// indexed by `other.poses`, eliminating per-frame `BTreeMap` node allocations, `String`
    /// clones, redundant parent binary searches, and a second `Vec<bool>` conversion.
    fn chain_mask_vec(&self, other: &Self, blocked: Option<&[bool]>) -> Vec<u8> {
        let len = other.poses.len();
        let mut state = vec![0u8; len]; // 0 = unvisited, 1 = false, 2 = true
        let mut chain: Vec<(usize, Option<usize>)> = Vec::new();
        let check_owners = !self.owners.is_empty() || !other.owners.is_empty();
        let check_joint_owners = !self.joint_owners.is_empty() || !other.joint_owners.is_empty();
        let poses = other.poses.slice();
        for start in 0..len {
            if state[start] != 0 {
                continue;
            }
            let (id, b) = &poses[start];
            // Fast path for root entities (no parent walk or chain allocation).
            if b.parent.is_none() {
                let good = blocked.is_none_or(|blk| !blk[start])
                    && self.poses.get_hinted(id, start).is_some_and(|a| {
                        a.transform_present == b.transform_present
                            && a.generation == b.generation
                            && a.version == b.version
                            && a.parent.is_none()
                            && (!check_owners || self.owners.get(id) == other.owners.get(id))
                            && (!check_joint_owners
                                || self.joint_owners.get(id) == other.joint_owners.get(id))
                    });
                state[start] = if good { 2 } else { 1 };
                continue;
            }
            chain.clear();
            let mut cursor = Some(start);
            let mut parent_missing = false;
            while let Some(idx) = cursor {
                if state[idx] != 0 {
                    break;
                }
                let parent_idx = match poses[idx].1.parent.as_deref() {
                    Some(parent) => match other.poses.index_of(parent) {
                        Some(p_idx) => Some(p_idx),
                        None => {
                            parent_missing = true;
                            None
                        }
                    },
                    None => None,
                };
                chain.push((idx, parent_idx));
                if chain.len() > len {
                    for (c_idx, _) in chain.drain(..) {
                        state[c_idx] = 1;
                    }
                    break;
                }
                cursor = parent_idx;
            }
            while let Some((idx, parent_idx)) = chain.pop() {
                let (id, b) = &poses[idx];
                let parent_ok = if parent_missing {
                    parent_missing = false;
                    false
                } else {
                    match parent_idx {
                        Some(p_idx) => state[p_idx] == 2,
                        None => b.parent.is_none(),
                    }
                };
                let good = parent_ok
                    && blocked.is_none_or(|blk| !blk[idx])
                    && self.poses.get_hinted(id, idx).is_some_and(|a| {
                        a.transform_present == b.transform_present
                            && a.generation == b.generation
                            && a.version == b.version
                            && a.parent == b.parent
                            && (!check_owners || self.owners.get(id) == other.owners.get(id))
                            && (!check_joint_owners
                                || self.joint_owners.get(id) == other.joint_owners.get(id))
                    });
                state[idx] = if good { 2 } else { 1 };
            }
        }
        state
    }
    fn sampling_mask_vec(&self, other: &Self) -> Vec<u8> {
        let base = self.chain_mask_vec(other, None);
        if self.joints.is_empty()
            && other.joints.is_empty()
            && self.sprite_skins.is_empty()
            && other.sprite_skins.is_empty()
            && other.joint_owners.is_empty()
        {
            return base;
        }
        let (mut blocked, mut any_blocked) = self.blocked_rig_poses_vec(other, &base);
        for (id, joint) in &other.joint_owners {
            let rig_ok = other
                .poses
                .index_of(&joint.rig)
                .is_some_and(|idx| base[idx] == 2);
            if !rig_ok
                && let Some(idx) = other.poses.index_of(id)
                && !blocked[idx]
            {
                blocked[idx] = true;
                any_blocked = true;
            }
        }
        if !any_blocked {
            return base;
        }
        self.chain_mask_vec(other, Some(&blocked))
    }
    #[cfg(test)]
    fn blocked_rig_poses(&self, other: &Self) -> BTreeSet<String> {
        let base = self.chain_mask_vec(other, None);
        let (blocked, _) = self.blocked_rig_poses_vec(other, &base);
        other
            .poses
            .slice()
            .iter()
            .enumerate()
            .filter(|(idx, _)| blocked[*idx])
            .map(|(_, (id, _))| id.clone())
            .collect()
    }
    fn blocked_rig_poses_vec(&self, other: &Self, mask: &[u8]) -> (Vec<bool>, bool) {
        let mut blocked = vec![false; other.poses.len()];
        let mut any_blocked = false;
        let mut mark = |id: &str| {
            if let Some(idx) = other.poses.index_of(id)
                && !blocked[idx]
            {
                blocked[idx] = true;
                any_blocked = true;
            }
        };
        let mask_ok = |id: &str| other.poses.index_of(id).is_some_and(|idx| mask[idx] == 2);
        for id in self.joints.keys().chain(other.joints.keys()) {
            let old = self.joints.get(id);
            let new = other.joints.get(id);
            if old != new
                || !mask_ok(id)
                || new.is_some_and(|joints| joints.iter().any(|joint| !mask_ok(joint)))
            {
                mark(id);
                for joint in old.into_iter().chain(new).flatten() {
                    mark(joint);
                }
            }
        }
        for id in self.sprite_skins.keys().chain(other.sprite_skins.keys()) {
            let old = self.sprite_skins.get(id);
            let new = other.sprite_skins.get(id);
            if old != new
                || !mask_ok(id)
                || new.is_some_and(|skin| skin.bones.iter().any(|bone| !mask_ok(&bone.entity)))
            {
                mark(id);
                for skin in old.into_iter().chain(new) {
                    for bone in &skin.bones {
                        mark(&bone.entity);
                    }
                }
            }
        }
        (blocked, any_blocked)
    }
    fn world_rigid_pose(&self, id: &str) -> Option<(Vec3, Quat)> {
        let pose = self.poses.get(id)?;
        if pose.parent.is_none() {
            let t = Vec3::from_array(pose.transform.translation);
            if !t.is_finite() {
                return None;
            }
            return Some((t, safe_quat(pose.transform.rotation)));
        }
        let mut chain = Vec::new();
        let mut cursor = Some(id);
        for _ in 0..=self.poses.len() {
            let Some(curr) = cursor else {
                break;
            };
            let entry = self.poses.get(curr)?;
            chain.push(&entry.transform);
            cursor = entry.parent.as_deref();
        }
        if cursor.is_some() {
            return None;
        }
        let mut mat = Mat4::IDENTITY;
        for transform in chain.into_iter().rev() {
            mat *= transform_matrix(transform);
        }
        rigid_pose_from_matrix(mat)
    }

    /// Collect platforms (and their scene ancestors) that must draw at the local
    /// predicted presentation time so local riders and nearby platforms share one
    /// synchronized moment instead of lagging behind the local player.
    fn shared_predicted_platforms(&self, local_peer: &str) -> BTreeSet<String> {
        let mut predicted = BTreeSet::new();
        let mut local_positions: Vec<Vec3> = Vec::new();
        let insert_ancestors = |frame: &PoseFrame, start: &str, out: &mut BTreeSet<String>| {
            let mut cursor = Some(start);
            for _ in 0..=frame.poses.len() {
                let Some(curr) = cursor else {
                    break;
                };
                if !out.insert(curr.to_owned()) {
                    break;
                }
                cursor = frame.poses.get(curr).and_then(|p| p.parent.as_deref());
            }
        };

        for (id, peer) in &self.owners {
            if peer != local_peer {
                continue;
            }
            if let Some((pos, _)) = self.world_rigid_pose(id) {
                local_positions.push(pos);
            }
            if let Some(parent) = self.poses.get(id).and_then(|p| p.parent.as_deref()) {
                insert_ancestors(self, parent, &mut predicted);
            }
            if let Some(ride) = self.rides.get(id) {
                insert_ancestors(self, &ride.platform, &mut predicted);
            }
        }

        if local_positions.is_empty() {
            return predicted;
        }

        let candidate_platforms = self
            .platforms
            .iter()
            .map(String::as_str)
            .chain(self.rides.values().map(|r| r.platform.as_str()));
        for pid in candidate_platforms {
            if predicted.contains(pid) {
                continue;
            }
            let Some((p_pos, _)) = self.world_rigid_pose(pid) else {
                continue;
            };
            let p_radius = self
                .poses
                .get(pid)
                .map(|p| {
                    let s = Vec3::from_array(p.transform.scale);
                    if s.is_finite() { 0.5 * s.length() } else { 0.0 }
                })
                .unwrap_or(0.0);
            let max_dist = NEARBY_PLATFORM_RADIUS_M + p_radius;
            let max_dist_sq = max_dist * max_dist;
            if local_positions
                .iter()
                .any(|&l_pos| l_pos.distance_squared(p_pos) <= max_dist_sq)
            {
                insert_ancestors(self, pid, &mut predicted);
            }
        }

        predicted
    }

    fn remote_delayed(
        &self,
        id: &str,
        local_peer: &str,
        shared_predicted: &BTreeSet<String>,
    ) -> bool {
        if shared_predicted.contains(id) {
            return false;
        }
        let mut cursor = Some(id);
        for _ in 0..=self.poses.len() {
            let Some(curr) = cursor else {
                return false;
            };
            if let Some(peer) = self.owners.get(curr) {
                if shared_predicted.contains(curr) {
                    return false;
                }
                return peer != local_peer;
            }
            cursor = self.poses.get(curr).and_then(|pose| pose.parent.as_deref());
        }
        false
    }
}

/// Result of querying `PresentationHistory::sprite_batches_bracket` for zero-copy staging.
pub enum SpriteBatchesBracket {
    /// Reuse an already-materialized batch buffer directly without cloning or interpolating.
    Shared(Arc<SpriteBatches2d>),
    /// Interpolate between two distinct tick snapshots directly into a renderer-owned scratch buffer.
    Interpolate {
        previous: Arc<SpriteBatches2d>,
        current: Arc<SpriteBatches2d>,
        alpha: f32,
    },
}

#[derive(Default)]
pub struct PresentationHistory {
    enabled: bool,
    previous: Option<PoseFrame>,
    current: Option<PoseFrame>,
    interpolated_batches: Arc<SpriteBatches2d>,
    captures: u64,
    snaps: u64,
    network: Option<NetworkPresentation>,
}

#[derive(Serialize)]
pub struct InterpolationStatus {
    pub enabled: bool,
    pub previous_tick: Option<u64>,
    pub current_tick: Option<u64>,
    pub buffered_entities: usize,
    pub captures: u64,
    pub snaps: u64,
    pub network_buffered_frames: usize,
    pub network_cursor: Option<f64>,
}

impl PresentationHistory {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool, engine: &Engine) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        self.snap(engine);
    }

    pub fn snap(&mut self, engine: &Engine) {
        let mut recycled = self.previous.take();
        let captured = self.enabled.then(|| {
            let prev = self
                .current
                .as_ref()
                .and_then(|f| f.sprite_batches.as_ref());
            let mut frame = recycled.take().unwrap_or_default();
            frame.capture_into(engine, prev);
            frame
        });
        self.current = captured;
        self.snaps = self.snaps.saturating_add(1);
        if let Some(network) = &mut self.network {
            let frame = PoseFrame::capture(
                engine,
                self.current
                    .as_ref()
                    .and_then(|f| f.sprite_batches.as_ref()),
            );
            network.cursor = frame.tick as f64;
            network.local_reset_epoch = frame.reset_epoch;
            network.frames = VecDeque::from([frame]);
        }
    }
    /// Reconciliation replaces a client Engine through validated restore, but
    /// retains server-owned remote brackets. Ordinary load/teleport snaps clear them.
    pub fn network_reconciled(&mut self, engine: &Engine) {
        let network = self.network.take();
        self.snap(engine);
        self.network = network;
        if let Some(network) = &mut self.network {
            network.local_reset_epoch = engine.world().presentation_reset_epoch();
        }
    }

    pub fn clear(&mut self) {
        self.previous = None;
        self.current = None;
        Arc::make_mut(&mut self.interpolated_batches)
            .batches
            .clear();
        self.network = None;
        self.snaps = self.snaps.saturating_add(1);
    }

    pub fn observe(&mut self, engine: &Engine) {
        if !self.enabled {
            return;
        }
        // Reuse the overwritten `previous` frame's allocated `Vec` capacity across ticks.
        let mut next = self.previous.take().unwrap_or_default();
        let prev_batches = self
            .current
            .as_ref()
            .and_then(|f| f.sprite_batches.as_ref());
        next.capture_into(engine, prev_batches);
        self.captures = self.captures.saturating_add(1);
        self.previous = self.current.take().filter(|prior| prior.compatible(&next));
        if self.previous.is_none() {
            self.snaps = self.snaps.saturating_add(1);
        }
        self.current = Some(next);
    }

    pub fn status(&self) -> InterpolationStatus {
        InterpolationStatus {
            enabled: self.enabled,
            previous_tick: self.previous.as_ref().map(|frame| frame.tick),
            current_tick: self.current.as_ref().map(|frame| frame.tick),
            buffered_entities: self.current.as_ref().map_or(0, |frame| frame.poses.len()),
            captures: self.captures,
            snaps: self.snaps,
            network_buffered_frames: self.network.as_ref().map_or(0, |n| n.frames.len()),
            network_cursor: self.network.as_ref().map(|n| n.cursor),
        }
    }

    fn pair(&self, engine: &Engine, alpha: f32) -> Option<(&PoseFrame, &PoseFrame)> {
        let previous = self.previous.as_ref()?;
        let current = self.current.as_ref()?;
        (self.enabled
            && alpha < 1.
            && current.tick == engine.tick()
            && current.epoch == engine.world().presentation_epoch())
        .then_some((previous, current))
    }

    pub fn network_connect(&mut self, engine: &Engine, peer: String, epoch: u64) {
        let frame = PoseFrame::capture(engine, None);
        self.network = Some(NetworkPresentation {
            cursor: frame.tick as f64,
            frames: VecDeque::from([frame]),
            peer,
            epoch,
            local_reset_epoch: engine.world().presentation_reset_epoch(),
        });
    }
    pub fn network_observe(&mut self, engine: &Engine, epoch: u64) {
        if let Some(network) = &mut self.network {
            let prev = network
                .frames
                .back()
                .and_then(|f| f.sprite_batches.as_ref());
            network.push(PoseFrame::capture(engine, prev), epoch);
        }
    }
    pub fn network_disconnect(&mut self) {
        self.network = None;
    }
    pub fn network_elapsed(&mut self, elapsed_seconds: f32) -> Result<(), String> {
        if !elapsed_seconds.is_finite() || !(0. ..=0.25).contains(&elapsed_seconds) {
            return Err("Network render elapsed time requires finite 0..0.25 seconds".into());
        }
        if let Some(network) = &mut self.network {
            let latest = network.frames.back().unwrap().tick as f64;
            let target = latest - 3. + elapsed_seconds as f64 * 60.;
            network.cursor = network.cursor.max(target).min(latest);
        }
        Ok(())
    }
    fn sampled(&self, engine: &Engine, alpha: f32) -> Result<PoseFrame, String> {
        checked_alpha(alpha)?;
        let mut sampled = if let Some(current) = self.current.as_ref()
            && current.tick == engine.tick()
            && current.epoch == engine.world().presentation_epoch()
        {
            current.clone()
        } else {
            PoseFrame::capture(
                engine,
                self.current
                    .as_ref()
                    .and_then(|f| f.sprite_batches.as_ref()),
            )
        };
        if let Some((previous, current)) = self.pair(engine, alpha) {
            let mask = previous.sampling_mask_vec(current);
            for (idx, (id, pose)) in sampled.poses.0.iter_mut().enumerate() {
                if mask.get(idx).copied().unwrap_or(0) == 2
                    && let (Some(a), Some(b)) = (
                        previous.poses.get_hinted(id, idx),
                        current.poses.get_hinted(id, idx),
                    )
                {
                    pose.transform = local_transform(&a.transform, &b.transform, alpha);
                }
            }
            apply_local_platform_rides(previous, current, &mut sampled, &mask, alpha);
        }
        if let Some(network) = &self.network {
            network.sample(&mut sampled);
        }
        Ok(sampled)
    }
    pub fn world_matrices(
        &self,
        engine: &Engine,
        alpha: f32,
    ) -> Result<BTreeMap<String, Mat4>, String> {
        checked_alpha(alpha)?;
        if self.network.is_none()
            && let Some((previous, current)) = self.pair(engine, alpha)
            && (previous.rides.is_empty() || current.rides.is_empty())
        {
            let mask = previous.sampling_mask_vec(current);
            let matrices = compose_matrices_vec(previous, current, Some(&mask), alpha)?;
            return Ok(current
                .poses
                .slice()
                .iter()
                .zip(matrices)
                .map(|((id, _), m)| (id.clone(), m))
                .collect());
        }
        let sampled = self.sampled(engine, alpha)?;
        interpolate_matrices(&sampled, &sampled, 0.)
    }
    pub fn entities(&self, engine: &Engine, alpha: f32) -> Result<Vec<RenderEntity>, String> {
        self.entities_cow(engine, alpha)
            .map(std::borrow::Cow::into_owned)
    }
    /// Borrow the engine's current presentation slice without cloning whenever no
    /// interpolation bracket or network remote history is active for this `alpha`.
    pub fn entities_cow<'a>(
        &self,
        engine: &'a Engine,
        alpha: f32,
    ) -> Result<std::borrow::Cow<'a, [RenderEntity]>, String> {
        checked_alpha(alpha)?;
        if self.pair(engine, alpha).is_none() && self.network.is_none() {
            return Ok(std::borrow::Cow::Borrowed(engine.presentation_ref()));
        }
        self.sample(engine, alpha, false)
            .map(|sample| std::borrow::Cow::Owned(sample.entities))
    }
    pub fn sample(
        &self,
        engine: &Engine,
        alpha: f32,
        include_matrices: bool,
    ) -> Result<PresentationSample, String> {
        checked_alpha(alpha)?;
        let mut entities = engine.presentation_ref().to_vec();
        if self.pair(engine, alpha).is_none() && self.network.is_none() {
            let matrices = if include_matrices {
                Some(self.world_matrices(engine, alpha)?)
            } else {
                None
            };
            return Ok(PresentationSample { entities, matrices });
        }
        // Fast path for local interpolation: compose straight from `(previous, current)`
        // without re-capturing a 3rd `PoseFrame` or building a `BTreeMap<String, Mat4>`
        // unless `include_matrices` is explicitly requested.
        if self.network.is_none()
            && let Some((previous, current)) = self.pair(engine, alpha)
            && (previous.rides.is_empty() || current.rides.is_empty())
        {
            let mask = previous.sampling_mask_vec(current);
            let matrices = compose_matrices_vec(previous, current, Some(&mask), alpha)?;
            apply_sampled_matrices(&mut entities, current, &matrices)?;
            let out_matrices = include_matrices.then(|| {
                current
                    .poses
                    .slice()
                    .iter()
                    .zip(matrices)
                    .map(|((id, _), m)| (id.clone(), m))
                    .collect()
            });
            return Ok(PresentationSample {
                entities,
                matrices: out_matrices,
            });
        }
        let sampled = self.sampled(engine, alpha)?;
        let matrices = compose_matrices_vec(&sampled, &sampled, None, 0.)?;
        apply_sampled_matrices(&mut entities, &sampled, &matrices)?;
        let out_matrices = include_matrices.then(|| {
            sampled
                .poses
                .slice()
                .iter()
                .zip(matrices)
                .map(|((id, _), m)| (id.clone(), m))
                .collect()
        });
        Ok(PresentationSample {
            entities,
            matrices: out_matrices,
        })
    }

    /// Sample game-owned 2D sprite batches (`engine.sprite_batches@1`) for presentation at `alpha`.
    /// Returns `Ok(None)` when the engine did not opt into `enable_sprite_batches()`.
    pub fn sprite_batches(
        &self,
        engine: &Engine,
        alpha: f32,
    ) -> Result<Option<SpriteBatches2d>, String> {
        self.sprite_batches_shared(engine, alpha)
            .map(|opt| opt.map(|arc| (*arc).clone()))
    }

    /// Zero-copy shared variant of `sprite_batches`: avoids cloning up to 65,536
    /// `SpriteInstance2d`s when `alpha == 1.0`, interpolation is disabled, or consecutive
    /// ticks carry identical sprite batch buffers.
    pub fn sprite_batches_shared(
        &self,
        engine: &Engine,
        alpha: f32,
    ) -> Result<Option<Arc<SpriteBatches2d>>, String> {
        checked_alpha(alpha)?;
        let Some(live) = engine.sprite_batches() else {
            return Ok(None);
        };
        if let Some((previous, current)) = self.pair(engine, alpha)
            && let (Some(prev_batches), Some(curr_batches)) =
                (&previous.sprite_batches, &current.sprite_batches)
        {
            if alpha == 1.0 || Arc::ptr_eq(prev_batches, curr_batches) {
                curr_batches.validate()?;
                return Ok(Some(Arc::clone(curr_batches)));
            }
            return interpolate_sprite_batches(prev_batches, curr_batches, alpha)
                .map(|sampled| Some(Arc::new(sampled)));
        }
        if let Some(current) = self.current.as_ref()
            && current.tick == engine.tick()
            && let Some(curr_batches) = &current.sprite_batches
            && curr_batches.as_ref() == live
        {
            curr_batches.validate()?;
            return Ok(Some(Arc::clone(curr_batches)));
        }
        live.validate()?;
        Ok(Some(Arc::new(live.clone())))
    }

    /// Return either a shared `Arc<SpriteBatches2d>` (when `alpha == 1.0`, interpolation is
    /// disabled, or consecutive ticks are identical) or the `(previous, current, alpha)` bracket
    /// so a renderer can interpolate directly into its own pooled `Arc` with zero allocations.
    pub fn sprite_batches_bracket(
        &self,
        engine: &Engine,
        alpha: f32,
    ) -> Result<Option<SpriteBatchesBracket>, String> {
        checked_alpha(alpha)?;
        let Some(live) = engine.sprite_batches() else {
            return Ok(None);
        };
        if let Some((previous, current)) = self.pair(engine, alpha)
            && let (Some(prev_batches), Some(curr_batches)) =
                (&previous.sprite_batches, &current.sprite_batches)
        {
            if alpha == 1.0 || Arc::ptr_eq(prev_batches, curr_batches) {
                curr_batches.validate()?;
                return Ok(Some(SpriteBatchesBracket::Shared(Arc::clone(curr_batches))));
            }
            return Ok(Some(SpriteBatchesBracket::Interpolate {
                previous: Arc::clone(prev_batches),
                current: Arc::clone(curr_batches),
                alpha,
            }));
        }
        if let Some(current) = self.current.as_ref()
            && current.tick == engine.tick()
            && let Some(curr_batches) = &current.sprite_batches
            && curr_batches.as_ref() == live
        {
            curr_batches.validate()?;
            return Ok(Some(SpriteBatchesBracket::Shared(Arc::clone(curr_batches))));
        }
        live.validate()?;
        Ok(Some(SpriteBatchesBracket::Shared(Arc::new(live.clone()))))
    }

    /// Zero-alloc pooled variant of `sprite_batches_shared`: reuses `self.interpolated_batches`
    /// in-place via `Arc::make_mut` when the caller drops the prior frame's `Arc` before the next
    /// query, avoiding a fresh multi-MB `Vec<SpriteInstance2d>` allocation on interpolated frames.
    pub fn sprite_batches_shared_pooled(
        &mut self,
        engine: &Engine,
        alpha: f32,
    ) -> Result<Option<Arc<SpriteBatches2d>>, String> {
        match self.sprite_batches_bracket(engine, alpha)? {
            None => Ok(None),
            Some(SpriteBatchesBracket::Shared(shared)) => Ok(Some(shared)),
            Some(SpriteBatchesBracket::Interpolate {
                previous,
                current,
                alpha,
            }) => {
                let target = Arc::make_mut(&mut self.interpolated_batches);
                engine_core::interpolate_sprite_batches_validated_into(
                    &previous, &current, alpha, target,
                )?;
                Ok(Some(Arc::clone(&self.interpolated_batches)))
            }
        }
    }

    /// Borrow interpolated sprite batches from the history's reusable scratch buffer
    /// (or directly from the active frame on `alpha == 1.0` / unchanged ticks).
    pub fn sprite_batches_cached<'a>(
        &'a mut self,
        engine: &'a Engine,
        alpha: f32,
    ) -> Result<Option<&'a SpriteBatches2d>, String> {
        checked_alpha(alpha)?;
        let Some(live) = engine.sprite_batches() else {
            return Ok(None);
        };
        let needs_interpolation = self.pair(engine, alpha).is_some_and(|(prev, curr)| {
            alpha < 1.0
                && matches!(
                    (&prev.sprite_batches, &curr.sprite_batches),
                    (Some(p), Some(c)) if !Arc::ptr_eq(p, c)
                )
        });
        if needs_interpolation {
            let (prev_batches, curr_batches) = {
                let (prev, curr) = self.pair(engine, alpha).unwrap();
                (
                    Arc::clone(prev.sprite_batches.as_ref().unwrap()),
                    Arc::clone(curr.sprite_batches.as_ref().unwrap()),
                )
            };
            let target = Arc::make_mut(&mut self.interpolated_batches);
            engine_core::interpolate_sprite_batches_validated_into(
                &prev_batches,
                &curr_batches,
                alpha,
                target,
            )?;
            return Ok(Some(self.interpolated_batches.as_ref()));
        }
        if let Some(current) = self.current.as_ref()
            && current.tick == engine.tick()
            && let Some(curr_batches) = &current.sprite_batches
            && curr_batches.as_ref() == live
        {
            curr_batches.validate()?;
            return Ok(Some(curr_batches.as_ref()));
        }
        live.validate()?;
        Ok(Some(live))
    }

    pub fn camera(&self, engine: &Engine, alpha: f32) -> Result<Option<FollowCameraView>, String> {
        checked_alpha(alpha)?;
        // A completed physics sweep protects one sampled ray, not the curve between
        // two views. Keep that resolved view for every render alpha, without doing
        // physics work during drawing. This also covers a newly enabled receipt
        // when an edit has invalidated the ordinary interpolation bracket.
        if engine_features::camera_composition_obstruction_active(engine.world()) {
            return follow_camera_view(engine.world());
        }
        let Some((previous, current)) = self.pair(engine, alpha) else {
            return follow_camera_view(engine.world());
        };
        // Disabling protection must not blend the prior corrected frame back into
        // the first unprotected view. Ordinary interpolation resumes next tick.
        if previous.camera_protected || current.camera_protected {
            return follow_camera_view(engine.world());
        }
        Ok(match (&previous.camera, &current.camera) {
            (Some(a), Some(b))
                if a.projection == b.projection && previous.camera_continuous(current) =>
            {
                Some(FollowCameraView {
                    target: Vec3::from_array(a.target)
                        .lerp(b.target.into(), alpha)
                        .to_array(),
                    yaw: a.yaw + shortest_angle(b.yaw - a.yaw) * alpha,
                    pitch: lerp(a.pitch, b.pitch, alpha),
                    // Base views never interpolate beyond admitted obstruction. Explicit
                    // composition distances follow their captured blend endpoints.
                    distance: if previous.camera_override || current.camera_override {
                        lerp(a.distance, b.distance, alpha)
                    } else {
                        lerp(a.distance, b.distance, alpha).min(b.distance)
                    },
                    fov_y: lerp(a.fov_y, b.fov_y, alpha),
                    projection: b.projection,
                    ortho_height: lerp(a.ortho_height, b.ortho_height, alpha),
                    near: b.near,
                    far: b.far,
                })
            }
            (_, current) => current.clone(),
        })
    }
}

pub fn checked_alpha(alpha: f32) -> Result<f32, String> {
    if alpha.is_finite() && (0. ..=1.).contains(&alpha) {
        Ok(alpha)
    } else {
        Err("Render interpolation alpha must be finite and within0..1".into())
    }
}

fn lerp(a: f32, b: f32, alpha: f32) -> f32 {
    a + (b - a) * alpha
}
fn shortest_angle(angle: f32) -> f32 {
    if angle > -std::f32::consts::PI && angle <= std::f32::consts::PI {
        return angle;
    }
    (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}
#[inline]
fn transform_matrix(t: &Transform) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        t.scale.into(),
        Quat::from_array(t.rotation),
        t.translation.into(),
    )
}
fn local_transform(a: &Transform, b: &Transform, alpha: f32) -> Transform {
    if alpha == 0. {
        return a.clone();
    }
    let from = Quat::from_array(a.rotation);
    let mut to = Quat::from_array(b.rotation);
    if from.dot(to) < 0. {
        to = -to;
    }
    Transform {
        translation: Vec3::from_array(a.translation)
            .lerp(b.translation.into(), alpha)
            .to_array(),
        rotation: (from * (1. - alpha) + to * alpha).normalize().to_array(),
        scale: Vec3::from_array(a.scale)
            .lerp(b.scale.into(), alpha)
            .to_array(),
    }
}
fn local_matrix(a: &Transform, b: &Transform, alpha: f32) -> Mat4 {
    if alpha == 0. {
        return transform_matrix(a);
    }
    let t = local_transform(a, b, alpha);
    transform_matrix(&t)
}

fn safe_quat(rotation: [f32; 4]) -> Quat {
    let q = Quat::from_array(rotation);
    if q.is_finite() && q.length_squared() > 1e-12 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

/// World-Y heading twist of a unit rotation, or identity if overturned.
fn heading_quat(q: Quat) -> Quat {
    let len_sq = q.y * q.y + q.w * q.w;
    if len_sq > 1e-6 {
        let inv = 1.0 / len_sq.sqrt();
        Quat::from_xyzw(0.0, q.y * inv, 0.0, q.w * inv)
    } else {
        Quat::IDENTITY
    }
}

fn slerp_shortest(a: Quat, b: Quat, alpha: f32) -> Quat {
    if alpha <= 0.0 {
        return a;
    }
    if alpha >= 1.0 {
        return b;
    }
    a.slerp(b, alpha).normalize()
}

fn rigid_pose_from_matrix(m: Mat4) -> Option<(Vec3, Quat)> {
    let t = m.w_axis.truncate();
    if !t.is_finite() {
        return None;
    }
    let x = m.x_axis.truncate();
    let y = m.y_axis.truncate();
    let z = m.z_axis.truncate();
    let lx = x.length_squared();
    let ly = y.length_squared();
    let lz = z.length_squared();
    if !lx.is_finite()
        || !ly.is_finite()
        || !lz.is_finite()
        || lx <= 1e-12
        || ly <= 1e-12
        || lz <= 1e-12
    {
        return None;
    }
    let xn = x / lx.sqrt();
    let yn = y / ly.sqrt();
    let zn = z / lz.sqrt();
    if xn.cross(yn).dot(zn) <= 1e-3 {
        return None;
    }
    let y_ortho = (yn - xn * xn.dot(yn)).normalize_or_zero();
    let z_ortho = xn.cross(y_ortho).normalize_or_zero();
    if y_ortho.length_squared() <= 0.5 || z_ortho.length_squared() <= 0.5 {
        return None;
    }
    let q = Quat::from_mat3(&glam::Mat3::from_cols(xn, y_ortho, z_ortho));
    if q.is_finite() && q.length_squared() > 1e-12 {
        Some((t, q.normalize()))
    } else {
        None
    }
}

/// Interpolate a rider in its carrier platform's rigid local space between `from` and `to`,
/// then compose that interpolated local pose onto the platform's drawn pose in `drawn`.
fn interpolate_in_platform_space(
    from: &PoseFrame,
    to: &PoseFrame,
    drawn: &PoseFrame,
    rider_id: &str,
    ride_from: &RideBinding,
    ride_to: &RideBinding,
    alpha: f32,
) -> Option<Transform> {
    if ride_from.platform != ride_to.platform {
        return None;
    }
    let pid = ride_to.platform.as_str();
    let (p_pos_a, p_rot_a) = from.world_rigid_pose(pid)?;
    let (p_pos_b, p_rot_b) = to.world_rigid_pose(pid)?;
    let (p_pos_d, p_rot_d) = drawn.world_rigid_pose(pid)?;
    let r_a = from.poses.get(rider_id)?;
    let r_b = to.poses.get(rider_id)?;
    if r_a.parent.is_some() || r_b.parent.is_some() {
        return None;
    }

    let foot_off_a = Vec3::from_array(ride_from.foot_offset);
    let foot_off_b = Vec3::from_array(ride_to.foot_offset);
    let r_pos_a = Vec3::from_array(r_a.transform.translation);
    let r_pos_b = Vec3::from_array(r_b.transform.translation);
    if !r_pos_a.is_finite() || !r_pos_b.is_finite() {
        return None;
    }

    let local_foot_a = p_rot_a.conjugate() * (r_pos_a + foot_off_a - p_pos_a);
    let local_foot_b = p_rot_b.conjugate() * (r_pos_b + foot_off_b - p_pos_b);
    let local_foot = local_foot_a.lerp(local_foot_b, alpha);
    let foot_off = foot_off_a.lerp(foot_off_b, alpha);
    let drawn_pos = p_pos_d + p_rot_d * local_foot - foot_off;

    let r_rot_a = safe_quat(r_a.transform.rotation);
    let r_rot_b = safe_quat(r_b.transform.rotation);
    let upright = ride_from.upright && ride_to.upright;
    let (ref_a, ref_b, ref_d) = if upright {
        (
            heading_quat(p_rot_a),
            heading_quat(p_rot_b),
            heading_quat(p_rot_d),
        )
    } else {
        (p_rot_a, p_rot_b, p_rot_d)
    };
    let local_rot_a = (ref_a.conjugate() * r_rot_a).normalize();
    let local_rot_b = (ref_b.conjugate() * r_rot_b).normalize();
    let local_rot = slerp_shortest(local_rot_a, local_rot_b, alpha);
    let drawn_rot = (ref_d * local_rot).normalize();

    let drawn_scale =
        Vec3::from_array(r_a.transform.scale).lerp(Vec3::from_array(r_b.transform.scale), alpha);
    if !drawn_pos.is_finite() || !drawn_rot.is_finite() || !drawn_scale.is_finite() {
        return None;
    }
    Some(Transform {
        translation: drawn_pos.to_array(),
        rotation: drawn_rot.to_array(),
        scale: drawn_scale.to_array(),
    })
}

fn apply_local_platform_rides(
    previous: &PoseFrame,
    current: &PoseFrame,
    sampled: &mut PoseFrame,
    mask: &[u8],
    alpha: f32,
) {
    if previous.rides.is_empty() || current.rides.is_empty() {
        return;
    }
    let mut eligible: Vec<(usize, String, RideBinding, RideBinding)> = Vec::new();
    for (id, curr_ride) in &current.rides {
        let Some(prev_ride) = previous.rides.get(id) else {
            continue;
        };
        if prev_ride.platform != curr_ride.platform || curr_ride.platform == *id {
            continue;
        }
        let Some(r_idx) = current.poses.index_of(id) else {
            continue;
        };
        if mask.get(r_idx).copied().unwrap_or(0) != 2 || current.poses.0[r_idx].1.parent.is_some() {
            continue;
        }
        let Some(p_idx) = current.poses.index_of(&curr_ride.platform) else {
            continue;
        };
        if mask.get(p_idx).copied().unwrap_or(0) != 2 {
            continue;
        }
        eligible.push((r_idx, id.clone(), prev_ride.clone(), curr_ride.clone()));
    }
    if eligible.is_empty() {
        return;
    }
    let mut resolved = vec![false; eligible.len()];
    for _ in 0..eligible.len() {
        let mut progressed = false;
        for i in 0..eligible.len() {
            if resolved[i] {
                continue;
            }
            let (r_idx, ref id, ref prev_ride, ref curr_ride) = eligible[i];
            let waiting_on_platform = eligible
                .iter()
                .enumerate()
                .any(|(j, (_, other_id, _, _))| !resolved[j] && other_id == &curr_ride.platform);
            if waiting_on_platform {
                continue;
            }
            if let Some(composed) = interpolate_in_platform_space(
                previous, current, sampled, id, prev_ride, curr_ride, alpha,
            ) {
                sampled.poses.0[r_idx].1.transform = composed;
            }
            resolved[i] = true;
            progressed = true;
        }
        if !progressed {
            break;
        }
    }
}

/// Transient authoritative pose history, never a simulation resource or save.
/// Hold at the latest known sample on underrun; never extrapolate remote motion.
struct NetworkPresentation {
    frames: VecDeque<PoseFrame>,
    peer: String,
    epoch: u64,
    cursor: f64,
    local_reset_epoch: u64,
}
impl NetworkPresentation {
    fn push(&mut self, frame: PoseFrame, epoch: u64) {
        if let Some(last) = self.frames.back() {
            if epoch == self.epoch && frame.tick <= last.tick {
                return;
            }
            // The existing server wire epoch remains a conservative whole-buffer
            // barrier, including server structural changes. Local frame masks
            // cannot reconstruct transient server edits absent from checkpoints.
            if epoch != self.epoch || frame.tick.saturating_sub(last.tick) > 15 {
                self.frames.clear();
                self.cursor = frame.tick as f64;
            }
        }
        self.epoch = epoch;
        self.frames.push_back(frame);
        while self.frames.len() > 16 {
            self.frames.pop_front();
        }
        self.cursor = self.cursor.max(self.frames.front().unwrap().tick as f64);
    }
    fn sample(&self, live: &mut PoseFrame) {
        if live.reset_epoch != self.local_reset_epoch {
            return;
        }
        let Some(current) = self.frames.back() else {
            return;
        };
        let a = self
            .frames
            .iter()
            .rev()
            .find(|f| f.tick as f64 <= self.cursor)
            .unwrap_or(&self.frames[0]);
        let b = self
            .frames
            .iter()
            .find(|f| f.tick as f64 >= self.cursor)
            .unwrap_or(current);
        let alpha = if a.tick == b.tick {
            0.
        } else {
            ((self.cursor - a.tick as f64) / (b.tick - a.tick) as f64).clamp(0., 1.) as f32
        };
        let first_mask = a.sampling_mask_vec(b);
        let live_mask = b.sampling_mask_vec(live);
        let shared_predicted = live.shared_predicted_platforms(&self.peer);

        let mut remote_world: Vec<(usize, usize)> = Vec::new();
        let mut remote_riders: Vec<(usize, usize, String, RideBinding, RideBinding)> = Vec::new();
        for (live_idx, (id, live_pose)) in live.poses.slice().iter().enumerate() {
            if live_mask[live_idx] != 2 || !live.remote_delayed(id, &self.peer, &shared_predicted) {
                continue;
            }
            let Some(b_idx) = b.poses.index_of_hinted(id, live_idx) else {
                continue;
            };
            if first_mask[b_idx] != 2 || a.poses.get_hinted(id, b_idx).is_none() {
                continue;
            }
            let ride_pair = if live_pose.parent.is_none() {
                match (a.rides.get(id), b.rides.get(id)) {
                    (Some(ra), Some(rb)) if ra.platform == rb.platform && ra.platform != *id => {
                        let p_ok = b
                            .poses
                            .index_of(&rb.platform)
                            .is_some_and(|bp| first_mask[bp] == 2)
                            && live
                                .poses
                                .index_of(&rb.platform)
                                .is_some_and(|lp| live_mask[lp] == 2)
                            && a.poses.get(&rb.platform).is_some();
                        p_ok.then(|| (ra.clone(), rb.clone()))
                    }
                    _ => None,
                }
            } else {
                None
            };
            if let Some((ra, rb)) = ride_pair {
                remote_riders.push((live_idx, b_idx, id.clone(), ra, rb));
            } else {
                remote_world.push((live_idx, b_idx));
            }
        }

        // Pass 1: update non-ridden remote entities (including distant remote platforms)
        // so every platform holds its final drawn pose before composing remote riders.
        for (live_idx, b_idx) in remote_world {
            let (id, pose) = &mut live.poses.0[live_idx];
            if let Some(a_pose) = a.poses.get_hinted(id, b_idx) {
                pose.transform =
                    local_transform(&a_pose.transform, &b.poses.0[b_idx].1.transform, alpha);
            }
        }

        // Pass 2: interpolate remote riders in platform-local space between `a` and `b`
        // and compose onto each platform's drawn pose in `live` (topological for stacked rides).
        let mut resolved = vec![false; remote_riders.len()];
        for _ in 0..remote_riders.len() {
            let mut progressed = false;
            for i in 0..remote_riders.len() {
                if resolved[i] {
                    continue;
                }
                let (live_idx, b_idx, ref id, ref ra, ref rb) = remote_riders[i];
                let waiting_on_platform = remote_riders
                    .iter()
                    .enumerate()
                    .any(|(j, (_, _, other_id, _, _))| !resolved[j] && other_id == &rb.platform);
                if waiting_on_platform {
                    continue;
                }
                let fallback = || {
                    a.poses.get_hinted(id, b_idx).map(|a_pose| {
                        local_transform(&a_pose.transform, &b.poses.0[b_idx].1.transform, alpha)
                    })
                };
                let next_transform =
                    interpolate_in_platform_space(a, b, live, id, ra, rb, alpha).or_else(fallback);
                if let Some(t) = next_transform {
                    live.poses.0[live_idx].1.transform = t;
                }
                resolved[i] = true;
                progressed = true;
            }
            if !progressed {
                for (i, (live_idx, b_idx, id, _, _)) in remote_riders.iter().enumerate() {
                    if !resolved[i]
                        && let Some(a_pose) = a.poses.get_hinted(id, *b_idx)
                    {
                        live.poses.0[*live_idx].1.transform = local_transform(
                            &a_pose.transform,
                            &b.poses.0[*b_idx].1.transform,
                            alpha,
                        );
                    }
                }
                break;
            }
        }
    }
}

fn compose_matrices_vec(
    previous: &PoseFrame,
    current: &PoseFrame,
    mask: Option<&[u8]>,
    alpha: f32,
) -> Result<Vec<Mat4>, String> {
    let poses = current.poses.slice();
    let len = poses.len();
    let mut result = vec![Mat4::IDENTITY; len];
    let mut computed = vec![false; len];
    let mut chain: Vec<(usize, Option<usize>)> = Vec::new();
    let compute_local = |idx: usize| -> Result<Mat4, String> {
        let (id, current_pose) = &poses[idx];
        if let Some(mask) = mask {
            if mask[idx] == 2 {
                let prior = previous
                    .poses
                    .get_hinted(id, idx)
                    .ok_or("Missing previous interpolation pose")?;
                Ok(local_matrix(
                    &prior.transform,
                    &current_pose.transform,
                    alpha,
                ))
            } else {
                Ok(transform_matrix(&current_pose.transform))
            }
        } else if alpha == 0. && std::ptr::eq(previous, current) {
            Ok(transform_matrix(&current_pose.transform))
        } else {
            let prior = previous
                .poses
                .get_hinted(id, idx)
                .ok_or("Missing previous interpolation pose")?;
            Ok(local_matrix(
                &prior.transform,
                &current_pose.transform,
                alpha,
            ))
        }
    };
    for start in 0..len {
        if computed[start] {
            continue;
        }
        // Root fast path: skip chain allocation and parent index lookup.
        if poses[start].1.parent.is_none() {
            result[start] = compute_local(start)?;
            computed[start] = true;
            continue;
        }
        chain.clear();
        let mut cursor = Some(start);
        while let Some(idx) = cursor {
            if computed[idx] {
                break;
            }
            let parent_idx = match poses[idx].1.parent.as_deref() {
                Some(parent) => Some(
                    current
                        .poses
                        .index_of(parent)
                        .ok_or("Missing interpolation parent")?,
                ),
                None => None,
            };
            chain.push((idx, parent_idx));
            if chain.len() > len {
                return Err("Cyclic interpolation hierarchy".into());
            }
            cursor = parent_idx;
        }
        while let Some((idx, parent_idx)) = chain.pop() {
            let local = compute_local(idx)?;
            let parent_mat = match parent_idx {
                Some(p_idx) => result[p_idx],
                None => Mat4::IDENTITY,
            };
            result[idx] = parent_mat * local;
            computed[idx] = true;
        }
    }
    Ok(result)
}

fn apply_sampled_matrices(
    entities: &mut [RenderEntity],
    current: &PoseFrame,
    matrices: &[Mat4],
) -> Result<(), String> {
    let poses = current.poses.slice();
    let mut hint = 0usize;
    for entity in entities {
        // Advance monotonic hint across sorted `poses` (O(1) per entity in UUID order).
        while hint < poses.len() && poses[hint].0 < entity.id {
            hint += 1;
        }
        if let Some(idx) = current.poses.index_of_hinted(&entity.id, hint) {
            let matrix = matrices[idx];
            entity.world_matrix = Some(matrix.to_cols_array_2d());
            // Inspection conveniences only. The exact composed matrix is the
            // authority for rendering, including nonuniform-scale shear.
            let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
            entity.translation = translation.to_array();
            entity.rotation = rotation.to_array();
            entity.scale = scale.to_array();
            if idx == hint {
                hint += 1;
            }
        }
        if let Some(skin) = &mut entity.sprite_skin {
            let source = current
                .sprite_skins
                .get(&entity.id)
                .ok_or("Missing interpolated sprite skin")?;
            skin.bone_world = source
                .bones
                .iter()
                .map(|bone| {
                    let idx = current
                        .poses
                        .index_of(&bone.entity)
                        .ok_or("Missing interpolated sprite bone")?;
                    Ok(engine_core::sprite_planar_matrix(matrices[idx])?.to_cols_array_2d())
                })
                .collect::<Result<_, String>>()?;
        }
        if let Some(skin) = &mut entity.skin {
            let joints = current
                .joints
                .get(&entity.id)
                .ok_or("Missing interpolated skin binding")?;
            skin.joint_world_matrices = joints
                .iter()
                .map(|id| {
                    current
                        .poses
                        .index_of(id)
                        .map(|idx| matrices[idx].to_cols_array_2d())
                        .ok_or_else(|| format!("Missing interpolated joint {id}"))
                })
                .collect::<Result<_, _>>()?;
        }
    }
    Ok(())
}

fn interpolate_matrices(
    previous: &PoseFrame,
    current: &PoseFrame,
    alpha: f32,
) -> Result<BTreeMap<String, Mat4>, String> {
    let matrices = compose_matrices_vec(previous, current, None, alpha)?;
    Ok(current
        .poses
        .slice()
        .iter()
        .zip(matrices)
        .map(|((id, _), m)| (id.clone(), m))
        .collect())
}

#[cfg(test)]
#[path = "presentation_tests.rs"]
mod tests;
