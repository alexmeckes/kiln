//! Shared transient desktop/browser presentation. Interpolate local TRS, then compose the full
//! hierarchy; decomposing a world matrix would destroy inherited shear. These
//! samples never enter an Engine snapshot, checkpoint, resource or system.
use crate::network::NetworkOwner;
pub use engine_core::interpolate_sprite_batches;
use engine_core::{Engine, RenderEntity, Skin, SpriteBatches2d, SpriteSkin2d, Transform};
use engine_features::{FollowCamera, FollowCameraView, Joint, follow_camera_view};
use glam::{Mat4, Quat, Vec3};
use serde::Serialize;
#[cfg(test)]
use std::collections::BTreeSet;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

pub type PresentationMatrices = BTreeMap<String, Mat4>;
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
    /// Memoize ancestry decisions into a flat `Vec<bool>` indexed by `other.poses`,
    /// eliminating per-frame `BTreeMap` node allocations and `String` clones.
    fn chain_mask_vec(&self, other: &Self, blocked: Option<&[bool]>) -> Vec<bool> {
        let len = other.poses.len();
        let mut state = vec![0u8; len]; // 0 = unvisited, 1 = false, 2 = true
        let mut chain = Vec::new();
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
                chain.push(idx);
                if chain.len() > len {
                    for idx in chain.drain(..) {
                        state[idx] = 1;
                    }
                    break;
                }
                cursor = match poses[idx].1.parent.as_deref() {
                    Some(parent) => match other.poses.index_of(parent) {
                        Some(parent_idx) => Some(parent_idx),
                        None => {
                            parent_missing = true;
                            None
                        }
                    },
                    None => None,
                };
            }
            while let Some(idx) = chain.pop() {
                let (id, b) = &poses[idx];
                let parent_ok = if parent_missing {
                    parent_missing = false;
                    false
                } else {
                    match b.parent.as_deref() {
                        Some(parent) => other
                            .poses
                            .index_of(parent)
                            .is_some_and(|p_idx| state[p_idx] == 2),
                        None => true,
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
        state.into_iter().map(|s| s == 2).collect()
    }
    fn sampling_mask_vec(&self, other: &Self) -> Vec<bool> {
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
                .is_some_and(|idx| base[idx]);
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
    fn blocked_rig_poses_vec(&self, other: &Self, mask: &[bool]) -> (Vec<bool>, bool) {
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
        let mask_ok = |id: &str| other.poses.index_of(id).is_some_and(|idx| mask[idx]);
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
    fn remote_owned(&self, id: &str, local_peer: &str) -> bool {
        let mut cursor = Some(id);
        for _ in 0..=self.poses.len() {
            let Some(id) = cursor else {
                return false;
            };
            if let Some(peer) = self.owners.get(id) {
                return peer != local_peer;
            }
            cursor = self.poses.get(id).and_then(|pose| pose.parent.as_deref());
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
                if mask.get(idx).copied().unwrap_or(false)
                    && let (Some(a), Some(b)) = (
                        previous.poses.get_hinted(id, idx),
                        current.poses.get_hinted(id, idx),
                    )
                {
                    pose.transform = local_transform(&a.transform, &b.transform, alpha);
                }
            }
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
        let remote_indices: Vec<usize> = live
            .poses
            .slice()
            .iter()
            .enumerate()
            .filter_map(|(idx, (id, _))| {
                (live_mask[idx] && live.remote_owned(id, &self.peer)).then_some(idx)
            })
            .collect();
        for live_idx in remote_indices {
            let (id, pose) = &mut live.poses.0[live_idx];
            if let Some(b_idx) = b.poses.index_of_hinted(id, live_idx)
                && first_mask[b_idx]
                && let Some(a_pose) = a.poses.get_hinted(id, b_idx)
            {
                pose.transform =
                    local_transform(&a_pose.transform, &b.poses.0[b_idx].1.transform, alpha);
            }
        }
    }
}

fn compose_matrices_vec(
    previous: &PoseFrame,
    current: &PoseFrame,
    mask: Option<&[bool]>,
    alpha: f32,
) -> Result<Vec<Mat4>, String> {
    let poses = current.poses.slice();
    let len = poses.len();
    let mut result = vec![Mat4::IDENTITY; len];
    let mut computed = vec![false; len];
    let mut chain = Vec::new();
    let compute_local = |idx: usize| -> Result<Mat4, String> {
        let (id, current_pose) = &poses[idx];
        if let Some(mask) = mask {
            if mask[idx] {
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
            chain.push(idx);
            if chain.len() > len {
                return Err("Cyclic interpolation hierarchy".into());
            }
            cursor = match poses[idx].1.parent.as_deref() {
                Some(parent) => Some(
                    current
                        .poses
                        .index_of(parent)
                        .ok_or("Missing interpolation parent")?,
                ),
                None => None,
            };
        }
        while let Some(idx) = chain.pop() {
            let local = compute_local(idx)?;
            let parent_mat = match poses[idx].1.parent.as_deref() {
                Some(parent) => {
                    let parent_idx = current
                        .poses
                        .index_of(parent)
                        .ok_or("Missing interpolation parent")?;
                    result[parent_idx]
                }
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
mod tests {
    use super::*;

    fn frame(tick: u64, entries: &[(&str, Option<&str>, Transform)]) -> PoseFrame {
        PoseFrame {
            tick,
            epoch: 0,
            reset_epoch: 0,
            joint_owners: BTreeMap::new(),
            camera_target: None,
            poses: entries
                .iter()
                .map(|(id, parent, transform)| {
                    (
                        id.to_string(),
                        LocalPose {
                            generation: 0,
                            transform_present: true,
                            version: 0,
                            parent: parent.map(str::to_owned),
                            transform: transform.clone(),
                        },
                    )
                })
                .collect(),
            joints: BTreeMap::new(),
            sprite_skins: BTreeMap::new(),
            sprite_batches: None,
            owners: BTreeMap::new(),
            camera_id: None,
            camera_override: false,
            camera_protected: false,
            camera_cut: 0,
            camera: None,
        }
    }
    #[test]
    fn remote_buffer_brackets_gaps_preserves_local_prediction_and_composes_children() {
        let make = |tick: u64, x: f32| {
            let mut f = frame(
                tick,
                &[
                    (
                        "local",
                        None,
                        Transform {
                            translation: [100., 0., 0.],
                            ..Default::default()
                        },
                    ),
                    (
                        "remote",
                        None,
                        Transform {
                            translation: [x, 0., 0.],
                            scale: [2., 1., 1.],
                            ..Default::default()
                        },
                    ),
                    (
                        "joint",
                        Some("remote"),
                        Transform {
                            translation: [1., 0., 0.],
                            ..Default::default()
                        },
                    ),
                ],
            );
            f.owners = BTreeMap::from([
                ("local".into(), "alice".into()),
                ("remote".into(), "bob".into()),
            ]);
            f
        };
        let mut n = NetworkPresentation {
            frames: VecDeque::from([make(0, 0.)]),
            cursor: 0.,
            epoch: 0,
            local_reset_epoch: 0,
            peer: "alice".into(),
        };
        n.push(make(6, 6.), 0);
        n.cursor = 3.;
        let mut live = make(8, 99.);
        n.sample(&mut live);
        assert_eq!(live.poses["remote"].transform.translation[0], 3.);
        assert_eq!(live.poses["local"].transform.translation[0], 100.);
        assert_eq!(
            interpolate_matrices(&live, &live, 0.).unwrap()["joint"]
                .w_axis
                .x,
            5.
        );
        n.cursor = 20.;
        n.sample(&mut live);
        assert_eq!(live.poses["remote"].transform.translation[0], 6.);
        n.push(make(7, 100.), 1); // Explicit authority presentation discontinuity.
        assert_eq!(n.frames.len(), 1);
        n.sample(&mut live);
        assert_eq!(live.poses["remote"].transform.translation[0], 100.);
        for tick in 8..40 {
            n.push(make(tick, tick as f32), 1);
        }
        assert_eq!(n.frames.len(), 16);
        let count = n.frames.len();
        n.push(make(30, 30.), 1);
        assert_eq!(n.frames.len(), count);
        let mut transferred = make(40, 40.);
        transferred.owners.insert("remote".into(), "alice".into());
        n.push(transferred, 1);
        assert_eq!(n.frames.len(), 16);
    }
    #[test]
    fn network_render_clock_never_rewinds_or_changes_simulation() {
        let make = |tick| frame(tick, &[("r", None, Transform::default())]);
        let mut h = PresentationHistory {
            network: Some(NetworkPresentation {
                frames: VecDeque::from([make(1), make(7)]),
                peer: "alice".into(),
                epoch: 0,
                local_reset_epoch: 0,
                cursor: 1.,
            }),
            ..Default::default()
        };
        h.network_elapsed(0.).unwrap();
        assert_eq!(h.network.as_ref().unwrap().cursor, 4.);
        h.network_elapsed(0.025).unwrap();
        let advanced = h.network.as_ref().unwrap().cursor;
        assert!(advanced > 5.4 && advanced < 5.6);
        h.network_elapsed(0.).unwrap();
        assert_eq!(h.network.as_ref().unwrap().cursor, advanced);
        h.network_elapsed(0.25).unwrap();
        assert_eq!(h.network.as_ref().unwrap().cursor, 7.);
        assert!(h.network_elapsed(f32::NAN).is_err());
        assert!(h.network_elapsed(-0.1).is_err());
        h.network_disconnect();
        assert!(h.network.is_none());
    }
    #[test]
    fn midpoint_recomposes_sheared_hierarchy_and_shortest_rotation() {
        let parent = Transform {
            scale: [2., 1., 1.],
            ..Transform::default()
        };
        let a = Transform::default();
        let b = Transform {
            translation: [2., 0., 0.],
            rotation: Quat::from_rotation_z(1.).to_array(),
            ..Transform::default()
        };
        let previous = frame(
            0,
            &[("p", None, parent.clone()), ("c", Some("p"), a.clone())],
        );
        let current = frame(
            1,
            &[("p", None, parent.clone()), ("c", Some("p"), b.clone())],
        );
        let actual = interpolate_matrices(&previous, &current, 0.5).unwrap()["c"];
        let expected = Mat4::from_scale([2., 1., 1.].into()) * local_matrix(&a, &b, 0.5);
        assert_eq!(actual, expected);
        assert_eq!(actual.w_axis.x, 2.);
        let opposite = Transform {
            rotation: [0., 0., 0., -1.],
            ..a.clone()
        };
        assert_eq!(local_matrix(&a, &opposite, 0.5), Mat4::IDENTITY);
    }
    #[test]
    fn epochs_topology_and_skipped_ticks_are_discontinuities() {
        let a = frame(4, &[("a", None, Transform::default())]);
        let mut b = frame(5, &[("a", None, Transform::default())]);
        assert!(a.compatible(&b));
        b.reset_epoch = 1;
        assert!(!a.compatible(&b));
        b.reset_epoch = 0;
        b.tick = 6;
        assert!(!a.compatible(&b));
        b.tick = 5;
        b.poses.get_mut("a").unwrap().parent = Some("other".into());
        assert!(a.compatible(&b));
        assert!(!a.continuous(&b, "a"));
        assert!(checked_alpha(f32::NAN).is_err());
        assert!(checked_alpha(-0.1).is_err());
        assert!(checked_alpha(1.).is_ok());
    }
    #[test]
    fn composed_camera_continuity_uses_cut_generation_without_live_target() {
        let mut previous = frame(1, &[]);
        let mut current = frame(2, &[]);
        assert!(!previous.camera_continuous(&current));
        current.camera_override = true;
        assert!(previous.camera_continuous(&current));
        previous.camera_override = true;
        current.camera_override = false;
        assert!(previous.camera_continuous(&current));
        current.camera_cut = 1;
        assert!(!previous.camera_continuous(&current));
    }

    #[cfg(feature = "physics3d")]
    #[test]
    fn final_camera_protection_holds_completed_view_across_activation_disable_restore_and_cuts() {
        use engine_core::{EngineBuilder, InputState, SystemDescriptor};
        use engine_features::{
            CameraCompositionObstructionConfig, CameraCompositionPlugin, CameraOverrideRequest,
            CameraSource, FeaturesPlugin, FollowCameraProjection,
            camera_composition_obstruction_active, configure_camera_composition_obstruction,
            request_camera_override,
        };
        use engine_model::{EntityDef, Scene};
        use engine_physics::{
            PhysicsCameraCompositionPlugin, PhysicsCameraPlugin, PhysicsPlugin, RigidBody,
        };
        use serde_json::json;
        const TARGET: &str = "24000000-0000-4000-8000-000000000001";
        const CAMERA: &str = "24000000-0000-4000-8000-000000000002";
        const WALL: &str = "24000000-0000-4000-8000-000000000003";
        let entity = |components| EntityDef {
            label: "Camera fixture".into(),
            parent: None,
            components,
        };
        let scene = Scene {
            schema_version: 1,
            id: "24000000-0000-4000-8000-000000000000".into(),
            label: "Final camera presentation".into(),
            entities: [
                (
                    TARGET.into(),
                    entity([("engine.transform3d@1".into(), json!(Transform::default()))].into()),
                ),
                (
                    CAMERA.into(),
                    entity(
                        [(
                            "engine.follow_camera@1".into(),
                            json!(FollowCamera {
                                target: TARGET.into(),
                                offset: [0.; 3],
                                pitch: 0.,
                                distance: 7.,
                                follow_factor: 1.,
                                ..Default::default()
                            }),
                        )]
                        .into(),
                    ),
                ),
                (
                    WALL.into(),
                    entity(
                        [
                            (
                                "engine.transform3d@1".into(),
                                json!(Transform {
                                    translation: [0., 0., 3.],
                                    scale: [8., 8., 1.],
                                    ..Default::default()
                                }),
                            ),
                            (
                                "engine.rigid_body@1".into(),
                                json!(RigidBody {
                                    kind: "fixed".into(),
                                    ..Default::default()
                                }),
                            ),
                            (
                                "engine.collider@1".into(),
                                json!({"shape":"box","sensor":false}),
                            ),
                        ]
                        .into(),
                    ),
                ),
            ]
            .into(),
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(PhysicsPlugin).unwrap();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(CameraCompositionPlugin).unwrap();
        builder.add_plugin(PhysicsCameraPlugin).unwrap();
        builder.add_plugin(PhysicsCameraCompositionPlugin).unwrap();
        for action in ["protect", "disable", "cut"] {
            builder
                .register_action(action, "Presentation fixture control", 0., 1.)
                .unwrap();
        }
        builder
            .add_system(
                SystemDescriptor::new("presentation_fixture.move").before("features.follow_camera"),
                |world, context| {
                    world.get_mut::<Transform>(TARGET).unwrap().translation[0] += 0.25;
                    if context.input.action("protect") > 0. || context.input.action("cut") > 0. {
                        configure_camera_composition_obstruction(
                            world,
                            Some(CameraCompositionObstructionConfig::default()),
                        )?;
                    }
                    if context.input.action("cut") > 0. {
                        let mut view = follow_camera_view(world)?.unwrap();
                        view.target = [10., 0., 0.];
                        view.projection = FollowCameraProjection::Orthographic;
                        request_camera_override(
                            world,
                            CameraOverrideRequest {
                                owner: world.entity_lifetime(TARGET).unwrap(),
                                source: CameraSource::View { view },
                                priority: 10,
                                blend_ticks: 0,
                            },
                        )?;
                    }
                    Ok(())
                },
            )
            .unwrap();
        // A policy change after sampling is a real saved pending state. This
        // leaves an adjacent protected/unprotected presentation bracket intact.
        builder
            .add_system(
                SystemDescriptor::new("presentation_fixture.disable")
                    .after("physics.camera_composition_obstruction"),
                |world, context| {
                    if context.input.action("disable") > 0. {
                        configure_camera_composition_obstruction(world, None)?;
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut engine = builder.build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);
        let input = |action: &str| InputState {
            actions: [(action.into(), 1.)].into(),
            ..Default::default()
        };
        let assert_completed = |history: &PresentationHistory, engine: &Engine| {
            let before = engine.checkpoint().unwrap();
            let view = follow_camera_view(engine.world()).unwrap();
            for alpha in [0., 0.5, 1.] {
                assert_eq!(history.camera(engine, alpha).unwrap(), view);
                history.sample(engine, alpha, true).unwrap();
            }
            assert_eq!(
                engine.checkpoint().unwrap(),
                before,
                "Presentation must be read-only"
            );
        };
        engine.step(input("protect")).unwrap();
        history.observe(&engine);
        assert!(camera_composition_obstruction_active(engine.world()));
        assert!(
            follow_camera_view(engine.world())
                .unwrap()
                .unwrap()
                .distance
                < 7.
        );
        assert_completed(&history, &engine);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert_completed(&history, &engine);
        engine.step(input("disable")).unwrap();
        history.observe(&engine);
        assert!(camera_composition_obstruction_active(engine.world()));
        assert_completed(&history, &engine);
        let pending = engine.checkpoint().unwrap();
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert!(!camera_composition_obstruction_active(engine.world()));
        assert!(history.pair(&engine, 0.).unwrap().0.camera_protected);
        assert_completed(&history, &engine);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        let a = history.camera(&engine, 0.).unwrap().unwrap();
        let b = history.camera(&engine, 1.).unwrap().unwrap();
        assert_ne!(
            a.target, b.target,
            "Ordinary interpolation resumes after the disabled bracket"
        );
        assert_eq!(
            history.camera(&engine, 0.5).unwrap().unwrap().target[0],
            (a.target[0] + b.target[0]) * 0.5
        );
        engine.restore(pending).unwrap();
        history.snap(&engine);
        assert_completed(&history, &engine);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert_completed(&history, &engine);
        engine.step(input("cut")).unwrap();
        history.observe(&engine);
        assert_completed(&history, &engine);
        assert_eq!(
            follow_camera_view(engine.world())
                .unwrap()
                .unwrap()
                .projection,
            FollowCameraProjection::Orthographic
        );
    }

    #[test]
    fn impulse_only_camera_snaps_when_base_target_is_recreated() {
        use engine_core::{EngineBuilder, InputState, SystemDescriptor};
        use engine_features::{
            CameraCompositionPlugin, CameraImpulseRequest, FeaturesPlugin, FollowCamera,
            add_camera_impulse,
        };
        use engine_model::{EntityDef, Scene};
        const TARGET: &str = "23000000-0000-4000-8000-000000000001";
        const CAMERA: &str = "23000000-0000-4000-8000-000000000002";
        fn target(x: f32) -> EntityDef {
            EntityDef {
                label: "Target".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::json!(Transform {
                        translation: [x, 0., 0.],
                        ..Transform::default()
                    }),
                )]),
            }
        }
        let scene = Scene {
            schema_version: 1,
            id: "23000000-0000-4000-8000-000000000003".into(),
            label: "Impulse continuity".into(),
            entities: BTreeMap::from([
                (TARGET.into(), target(0.)),
                (
                    CAMERA.into(),
                    EntityDef {
                        label: "Camera".into(),
                        parent: None,
                        components: BTreeMap::from([(
                            "engine.follow_camera@1".into(),
                            serde_json::json!(FollowCamera {
                                target: TARGET.into(),
                                follow_factor: 1.,
                                ..FollowCamera::default()
                            }),
                        )]),
                    },
                ),
            ]),
        };
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(CameraCompositionPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("replace_camera_target").before("features.follow_camera"),
                |world, _| {
                    if world.tick() == 1 {
                        world.despawn(TARGET)?;
                        world.spawn(TARGET, target(40.))?;
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut engine = builder.build(scene, 1).unwrap();
        let owner = engine.world().entity_lifetime(CAMERA).unwrap();
        engine = engine
            .edited_candidate(|world| {
                add_camera_impulse(
                    world,
                    CameraImpulseRequest {
                        owner,
                        translation: [1., 0., 0.],
                        yaw: 0.,
                        pitch: 0.,
                        duration_ticks: 10,
                        wave: engine_features::CameraImpulseWave::Decay,
                    },
                )?;
                Ok(())
            })
            .unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        let previous = PoseFrame::capture(&engine, None);
        assert!(!previous.camera_override);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        let current = PoseFrame::capture(&engine, previous.sprite_batches.as_ref());
        assert!(!current.camera_override);
        assert!(!previous.camera_continuous(&current));
        let exact = follow_camera_view(engine.world()).unwrap();
        assert_eq!(history.camera(&engine, 0.5).unwrap(), exact);
    }

    #[test]
    fn camera_yaw_crosses_wrap_on_short_arc() {
        let a = std::f32::consts::PI - 0.1;
        let b = -std::f32::consts::PI + 0.1;
        assert!((shortest_angle(b - a) - 0.2).abs() < 0.000001);
    }
    #[test]
    fn skin_hierarchy_replay_restore_and_teleport_share_one_pose() {
        use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor};
        use engine_model::{EntityDef, Scene};
        const ROOT: &str = "11000000-0000-4000-8000-000000000001";
        const MESH: &str = "11000000-0000-4000-8000-000000000002";
        const JOINT: &str = "11000000-0000-4000-8000-000000000003";
        fn move_pose(world: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            world.get_mut::<Transform>(ROOT).unwrap().translation[0] += 2.;
            world.get_mut::<Transform>(JOINT).unwrap().rotation =
                Quat::from_rotation_z((world.tick() + 1) as f32 * 0.4).to_array();
            if world.tick() == 1 {
                world.get_mut::<Transform>(ROOT).unwrap().translation[0] += 100.;
                world.mark_presentation_discontinuity();
            }
            Ok(())
        }
        let entity = |label: &str, parent: Option<&str>, transform: Transform| EntityDef {
            label: label.into(),
            parent: parent.map(str::to_owned),
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                serde_json::to_value(transform).unwrap(),
            )]),
        };
        let mut mesh = entity("mesh", Some(ROOT), Transform::default());
        mesh.components.insert(
            "engine.mesh@1".into(),
            serde_json::json!({"asset":"0".repeat(64),"node_index":0}),
        );
        mesh.components.insert(
            "engine.skin@1".into(),
            serde_json::json!({"skin_index":0,"joints":[JOINT]}),
        );
        let scene = Scene {
            schema_version: 1,
            id: "11000000-0000-4000-8000-000000000004".into(),
            label: "Interpolated skin".into(),
            entities: BTreeMap::from([
                (
                    ROOT.into(),
                    entity(
                        "root",
                        None,
                        Transform {
                            scale: [2., 1., 1.],
                            ..Transform::default()
                        },
                    ),
                ),
                (MESH.into(), mesh),
                (
                    JOINT.into(),
                    entity("joint", Some(ROOT), Transform::default()),
                ),
            ]),
        };
        let mut builder = EngineBuilder::new();
        builder
            .add_system(SystemDescriptor::new("move_pose"), move_pose)
            .unwrap();
        let mut engine = builder.clone().build(scene.clone(), 1).unwrap();
        let mut exact = builder.build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);
        engine.step(InputState::default()).unwrap();
        exact.step(InputState::default()).unwrap();
        history.observe(&engine);
        let before = serde_json::to_value(engine.snapshot().unwrap()).unwrap();
        let checkpoint = engine.checkpoint().unwrap();
        let halfway = history.entities(&engine, 0.5).unwrap();
        let mesh = halfway.iter().find(|entity| entity.id == MESH).unwrap();
        let joint = halfway.iter().find(|entity| entity.id == JOINT).unwrap();
        assert_eq!(mesh.translation[0], 1.);
        assert_eq!(
            mesh.skin.as_ref().unwrap().joint_world_matrices[0],
            joint.world_matrix.unwrap()
        );
        for alpha in [0., 0.25, 0.5, 1.] {
            history.entities(&engine, alpha).unwrap();
            history.camera(&engine, alpha).unwrap();
        }
        assert_eq!(
            before,
            serde_json::to_value(engine.snapshot().unwrap()).unwrap()
        );
        assert_eq!(
            before,
            serde_json::to_value(exact.snapshot().unwrap()).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&checkpoint).unwrap(),
            serde_json::to_value(engine.checkpoint().unwrap()).unwrap()
        );
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert!(
            history.previous.is_none(),
            "Explicit game teleport snaps the entire rig"
        );
        assert_eq!(
            history.entities(&engine, 0.).unwrap(),
            engine.presentation()
        );
        engine.restore(checkpoint).unwrap();
        assert_eq!(
            history.entities(&engine, 0.5).unwrap(),
            engine.presentation(),
            "Restore epoch rejects stale history even before a host reset"
        );
    }
    #[test]
    fn same_uuid_replacement_snaps_instead_of_blending_removed_entity() {
        use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
        use engine_model::{EntityDef, Scene};
        const ACTOR: &str = "22000000-0000-4000-8000-000000000001";
        fn entity(x: f32) -> EntityDef {
            EntityDef {
                label: "Actor".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::to_value(Transform {
                        translation: [x, 0., 0.],
                        ..Transform::default()
                    })
                    .unwrap(),
                )]),
            }
        }
        fn replace(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
            if world.tick() == 0 {
                world.get_mut::<Transform>(ACTOR).unwrap().translation[0] = 2.;
            } else {
                world.despawn(ACTOR)?;
                world.spawn(ACTOR, entity(40.))?;
            }
            Ok(())
        }
        let scene = Scene {
            schema_version: 1,
            id: "22000000-0000-4000-8000-000000000002".into(),
            label: "Replacement discontinuity".into(),
            entities: BTreeMap::from([(ACTOR.into(), entity(0.))]),
        };
        let mut builder = EngineBuilder::new();
        builder
            .add_system(SystemDescriptor::new("replace_actor"), replace)
            .unwrap();
        let mut engine = builder.build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert_eq!(
            history.entities(&engine, 0.5).unwrap()[0].translation[0],
            1.
        );
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert!(
            history.previous.is_some(),
            "Lifetime checks snap the affected entity without discarding the frame"
        );
        let before = serde_json::to_value(engine.snapshot().unwrap()).unwrap();
        for alpha in [0., 0.5, 1.] {
            assert_eq!(
                history.entities(&engine, alpha).unwrap(),
                engine.presentation()
            );
        }
        assert_eq!(
            before,
            serde_json::to_value(engine.snapshot().unwrap()).unwrap()
        );
    }

    #[test]
    fn weighted_sprite_palette_uses_interpolated_bones_and_snaps_rebinding() {
        use engine_core::{
            EngineBuilder, InputState, SPRITE_SKIN2D, Sprite, SpriteVertex2d, SystemDescriptor,
            prepare_sprite_skin2d,
        };
        use engine_model::{EntityDef, Scene};
        let owner = "77000000-0000-4000-8000-000000000001";
        let bone = "77000000-0000-4000-8000-000000000002";
        let entity = || EntityDef {
            label: "Planar interpolation".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                serde_json::json!(Transform::default()),
            )]),
        };
        let mut s = Scene {
            schema_version: 1,
            id: "77000000-0000-4000-8000-000000000000".into(),
            label: "Planar".into(),
            entities: BTreeMap::from([(owner.into(), entity()), (bone.into(), entity())]),
        };
        s.entities.get_mut(owner).unwrap().components.insert(
            "engine.sprite@1".into(),
            serde_json::json!(Sprite {
                texture: "a".repeat(64),
                ..Default::default()
            }),
        );
        let v = |p| SpriteVertex2d {
            position: p,
            uv: [0.5; 2],
            joints: [0; 4],
            weights: [1., 0., 0., 0.],
        };
        let skin = prepare_sprite_skin2d(
            &s,
            owner,
            vec![bone.into()],
            vec![v([0., 0.]), v([1., 0.]), v([0., 1.])],
            vec![[0, 1, 2]],
        )
        .unwrap();
        s.entities
            .get_mut(owner)
            .unwrap()
            .components
            .insert(SPRITE_SKIN2D.into(), serde_json::json!(skin));
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("rotate"), move |w, _| {
            w.get_mut::<Transform>("77000000-0000-4000-8000-000000000002")
                .unwrap()
                .rotation = Quat::from_rotation_z(1.).to_array();
            Ok(())
        })
        .unwrap();
        let mut e = b.build(s, 1).unwrap();
        let mut h = PresentationHistory::default();
        h.set_enabled(true, &e);
        e.step(InputState::default()).unwrap();
        h.observe(&e);
        let before = e.checkpoint().unwrap();
        let p = h.entities(&e, 0.5).unwrap();
        let sprite = p.iter().find(|p| p.id == owner).unwrap();
        let bone = p.iter().find(|p| p.id == bone).unwrap();
        assert_eq!(
            sprite.sprite_skin.as_ref().unwrap().bone_world[0],
            engine_core::sprite_planar_matrix(Mat4::from_cols_array_2d(
                &bone.world_matrix.unwrap()
            ))
            .unwrap()
            .to_cols_array_2d()
        );
        let vertices =
            engine_core::deform_sprite_skin(sprite.sprite_skin.as_ref().unwrap(), Mat4::IDENTITY)
                .unwrap();
        let expected = (Quat::from_rotation_z(0.5) * Vec3::X).truncate();
        assert!((glam::Vec2::from_array(vertices[1]) - expected).length() < 1e-6);
        assert_eq!(e.checkpoint().unwrap(), before);
        let mut changed = h.current.as_ref().unwrap().clone();
        changed.tick += 1;
        changed.sprite_skins.get_mut(owner).unwrap().vertices[0].uv = [0.; 2];
        assert!(
            h.current
                .as_ref()
                .unwrap()
                .blocked_rig_poses(&changed)
                .contains(owner)
        );
    }
    #[test]
    fn lifecycle_changes_snap_only_affected_pose_chains_and_global_resets_snap_all() {
        use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
        use engine_model::{EntityDef, Scene};
        const A: &str = "33000000-0000-4000-8000-000000000001";
        const B: &str = "33000000-0000-4000-8000-000000000002";
        const CHILD: &str = "33000000-0000-4000-8000-000000000003";
        const TEMP: &str = "33000000-0000-4000-8000-000000000004";
        fn entity(x: f32, parent: Option<&str>) -> EntityDef {
            EntityDef {
                label: "Pose".into(),
                parent: parent.map(str::to_owned),
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::to_value(Transform {
                        translation: [x, 0., 0.],
                        ..Default::default()
                    })
                    .unwrap(),
                )]),
            }
        }
        fn edit(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
            world.get_mut::<Transform>(A).unwrap().translation[0] += 2.;
            world.get_mut::<Transform>(B).unwrap().translation[0] += 2.;
            match world.tick() {
                0 => world.spawn(TEMP, entity(0., None))?,
                1 => {
                    world.despawn(TEMP)?;
                }
                2 => {
                    world.set_parent(A, Some(B))?;
                    world.set_parent(A, None)?;
                }
                3 => {
                    let pose = world.get::<Transform>(A).unwrap().clone();
                    world.remove_component::<Transform>(A)?;
                    world.insert(A, pose)?;
                }
                4 => {
                    world.despawn(A)?;
                    world.spawn(A, entity(40., None))?;
                }
                5 => world.mark_presentation_discontinuity(),
                _ => {}
            }
            Ok(())
        }
        let mut builder = EngineBuilder::new();
        builder
            .add_system(SystemDescriptor::new("lifecycle_motion"), edit)
            .unwrap();
        let scene = Scene {
            schema_version: 1,
            id: "33000000-0000-4000-8000-000000000099".into(),
            label: "Selective presentation".into(),
            entities: BTreeMap::from([
                (A.into(), entity(0., None)),
                (B.into(), entity(100., None)),
                (CHILD.into(), entity(1., Some(A))),
            ]),
        };
        let mut engine = builder.build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);
        for tick in 0..6 {
            engine.step(InputState::default()).unwrap();
            history.observe(&engine);
            let before = engine.checkpoint().unwrap();
            let sampled = history.entities(&engine, 0.5).unwrap();
            let x = |id: &str| sampled.iter().find(|e| e.id == id).unwrap().translation[0];
            let live_a = engine.world().get::<Transform>(A).unwrap().translation[0];
            let live_b = engine.world().get::<Transform>(B).unwrap().translation[0];
            assert_eq!(
                x(A),
                if tick < 2 { live_a - 1. } else { live_a },
                "actor tick{tick}"
            );
            assert_eq!(
                x(B),
                if tick == 5 { live_b } else { live_b - 1. },
                "unrelated tick{tick}"
            );
            if tick < 4 {
                assert_eq!(x(CHILD), x(A) + 1.);
            }
            assert!(history.entities(&engine, f32::NAN).is_err());
            assert!(matches!(
                history.entities_cow(&engine, 1.0).unwrap(),
                std::borrow::Cow::Borrowed(_)
            ));
            assert_eq!(
                history.entities_cow(&engine, 0.5).unwrap().as_ref(),
                sampled.as_slice()
            );
            assert_eq!(engine.checkpoint().unwrap(), before);
        }
    }
    #[test]
    fn remote_partial_lifetimes_and_local_resets_never_blend_stale_poses() {
        let mut a = frame(
            1,
            &[
                ("remote", None, Transform::default()),
                ("local", None, Transform::default()),
            ],
        );
        a.owners.insert("remote".into(), "bob".into());
        let mut b = a.clone();
        b.tick = 2;
        b.poses.get_mut("remote").unwrap().transform.translation[0] = 2.;
        let mut network = NetworkPresentation {
            frames: VecDeque::from([a.clone(), b.clone()]),
            peer: "alice".into(),
            epoch: 0,
            cursor: 1.5,
            local_reset_epoch: 0,
        };
        let mut live = b.clone();
        network.sample(&mut live);
        assert_eq!(live.poses["remote"].transform.translation[0], 1.);
        live = b.clone();
        live.reset_epoch = 1;
        network.sample(&mut live);
        assert_eq!(live.poses["remote"].transform.translation[0], 2.);
        live = b.clone();
        live.poses.get_mut("remote").unwrap().generation = 9;
        network.sample(&mut live);
        assert_eq!(live.poses["remote"].transform.translation[0], 2.);
        live = b.clone();
        live.joints.insert("remote".into(), vec!["local".into()]);
        network.sample(&mut live);
        assert_eq!(
            live.poses["remote"].transform.translation[0], 2.,
            "Live skin rebinding cannot reuse an older remote palette"
        );
        b.tick = 3;
        b.poses.remove("remote");
        b.owners.remove("remote");
        network.push(b.clone(), 0);
        live = b;
        network.sample(&mut live);
        assert_eq!(live.poses["local"].transform.translation[0], 0.);
        a.tick = 4;
        a.reset_epoch = 2;
        network.push(a, 1);
        assert_eq!(network.frames.len(), 1);
    }

    #[test]
    fn sprite_batches_history_interpolates_two_ticks_over_entity_cap_and_snaps_on_reset() {
        use engine_core::{
            EngineBuilder, EngineWorld, InputState, SpriteBatch2d, SpriteBlend, SpriteInstance2d,
            SystemDescriptor, TickContext,
        };
        use engine_model::Scene;

        fn move_batches(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
            let tick = (ctx.tick + 1) as f32;
            let batches = world.sprite_batches_mut().expect("sprite batches enabled");
            batches.batches.clear();
            let mut instances = Vec::with_capacity(5000);
            for i in 0..5000u32 {
                instances.push(SpriteInstance2d {
                    id: i + 1,
                    position: [i as f32 + tick * 2.0, tick * 4.0, 0.0],
                    rotation: if tick <= 1.0 { 3.0 } else { -3.0 },
                    tint: [2.0, 1.0, 0.5, 1.0],
                    ..Default::default()
                });
            }
            batches.batches.push(SpriteBatch2d {
                texture: "b".repeat(64),
                filter: "linear".into(),
                layer: 1,
                blend: SpriteBlend::Additive,
                instances,
            });
            Ok(())
        }

        let mut builder = EngineBuilder::new();
        builder.enable_sprite_batches().unwrap();
        builder
            .add_system(SystemDescriptor::new("move_batches"), move_batches)
            .unwrap();
        let scene = Scene {
            schema_version: 1,
            id: "33000000-0000-4000-8000-000000000098".into(),
            label: "Sprite batch presentation".into(),
            entities: BTreeMap::new(),
        };
        let mut engine = builder.build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);

        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);

        let mid = history
            .sprite_batches(&engine, 0.5)
            .unwrap()
            .expect("batches present");
        assert_eq!(mid.batches.len(), 1);
        assert_eq!(mid.batches[0].instances.len(), 5000);
        let first = &mid.batches[0].instances[0];
        // Tick 1: x = 2.0, y = 4.0; Tick 2: x = 4.0, y = 8.0 -> midpoint (3.0, 6.0)
        assert!((first.position[0] - 3.0).abs() < 1e-4);
        assert!((first.position[1] - 6.0).abs() < 1e-4);
        assert!((first.rotation - std::f32::consts::PI).abs() < 1e-4);

        // Snap clears previous bracket so alpha 0.25 returns current tick pose without blending.
        history.snap(&engine);
        let snapped = history
            .sprite_batches(&engine, 0.25)
            .unwrap()
            .expect("batches present");
        assert!((snapped.batches[0].instances[0].position[0] - 4.0).abs() < 1e-4);

        // Checkpoint/restore roundtrip preserves the registered resource cleanly.
        let checkpoint = engine.checkpoint().unwrap();
        engine.restore(checkpoint).unwrap();
        assert_eq!(engine.sprite_batches().unwrap().total_instances(), 5000);
    }

    #[test]
    fn sprite_batches_shared_pooled_reuses_arc_allocation_across_alphas() {
        use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
        use engine_model::{Scene, SpriteBatch2d, SpriteBlend, SpriteInstance2d};

        fn advance(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
            let tick = (ctx.tick + 1) as f32;
            let batches = world.sprite_batches_mut().expect("batches enabled");
            batches.batches.clear();
            batches.batches.push(SpriteBatch2d {
                texture: "d".repeat(64),
                filter: "linear".into(),
                layer: 0,
                blend: SpriteBlend::Alpha,
                instances: (1..=64u32)
                    .map(|id| SpriteInstance2d {
                        id,
                        position: [id as f32 + tick * 2.0, 0.0, 0.0],
                        ..Default::default()
                    })
                    .collect(),
            });
            Ok(())
        }

        let mut builder = EngineBuilder::new();
        builder.enable_sprite_batches().unwrap();
        builder
            .add_system(SystemDescriptor::new("advance"), advance)
            .unwrap();
        let scene = Scene {
            schema_version: 1,
            id: "33000000-0000-4000-8000-00000000009a".into(),
            label: "Pooled Arc reuse".into(),
            entities: BTreeMap::new(),
        };
        let mut engine = builder.build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);

        let first = history
            .sprite_batches_shared_pooled(&engine, 0.25)
            .unwrap()
            .expect("interpolated batches");
        let first_ptr = first.batches[0].instances.as_ptr();
        assert!((first.batches[0].instances[0].position[0] - 3.5).abs() < 1e-4);
        drop(first);

        let second = history
            .sprite_batches_shared_pooled(&engine, 0.75)
            .unwrap()
            .expect("interpolated batches");
        assert_eq!(second.batches[0].instances.as_ptr(), first_ptr);
        assert!((second.batches[0].instances[0].position[0] - 4.5).abs() < 1e-4);
    }

    #[test]
    fn sprite_batches_shared_reuses_arc_on_unchanged_and_alpha_one() {
        use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
        use engine_model::{Scene, SpriteBatch2d, SpriteBlend, SpriteInstance2d};
        use std::sync::Arc;

        fn seed_once(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
            if ctx.tick == 0 {
                let batches = world.sprite_batches_mut().expect("sprite batches enabled");
                batches.batches.push(SpriteBatch2d {
                    texture: "c".repeat(64),
                    filter: "linear".into(),
                    layer: 0,
                    blend: SpriteBlend::Alpha,
                    instances: vec![SpriteInstance2d {
                        id: 1,
                        position: [1.0, 2.0, 0.0],
                        ..Default::default()
                    }],
                });
            }
            Ok(())
        }

        let mut builder = EngineBuilder::new();
        builder.enable_sprite_batches().unwrap();
        builder
            .add_system(SystemDescriptor::new("seed_once"), seed_once)
            .unwrap();
        let scene = Scene {
            schema_version: 1,
            id: "33000000-0000-4000-8000-000000000099".into(),
            label: "Shared sprite batch Arc reuse".into(),
            entities: BTreeMap::new(),
        };
        let mut engine = builder.build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);

        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        let first = history
            .sprite_batches_shared(&engine, 1.0)
            .unwrap()
            .expect("batches present");
        let again = history
            .sprite_batches_shared(&engine, 1.0)
            .unwrap()
            .expect("batches present");
        assert!(Arc::ptr_eq(&first, &again));

        // Next tick leaves sprite_batches untouched: PoseFrame::capture reuses the Arc,
        // and even mid-frame alpha 0.5 returns the same Arc without cloning or interpolating.
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        let unchanged_mid = history
            .sprite_batches_shared(&engine, 0.5)
            .unwrap()
            .expect("batches present");
        assert!(Arc::ptr_eq(&first, &unchanged_mid));

        let cached = history
            .sprite_batches_cached(&engine, 0.5)
            .unwrap()
            .expect("cached batches present");
        assert_eq!(cached, first.as_ref());
    }

    #[test]
    fn observe_reuses_pose_frame_vec_allocation_in_steady_state() {
        use engine_core::{EngineBuilder, InputState};
        use engine_model::{EntityDef, Scene};

        let mut entities = BTreeMap::new();
        for i in 0..32u32 {
            let id = format!("44000000-0000-4000-8000-{i:012}");
            entities.insert(
                id,
                EntityDef {
                    label: format!("e{i}"),
                    parent: None,
                    components: BTreeMap::from([(
                        "engine.transform3d@1".into(),
                        serde_json::to_value(Transform::default()).unwrap(),
                    )]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "44000000-0000-4000-8000-0000000000ff".into(),
            label: "PoseFrame steady-state reuse".into(),
            entities,
        };
        let mut engine = EngineBuilder::new().build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);

        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        let ptr_a = history.previous.as_ref().unwrap().poses.as_ptr();
        let ptr_b = history.current.as_ref().unwrap().poses.as_ptr();
        let cap_a = history.previous.as_ref().unwrap().poses.capacity();
        let cap_b = history.current.as_ref().unwrap().poses.capacity();
        assert_ne!(ptr_a, ptr_b);
        assert!(cap_a >= 32 && cap_b >= 32);

        // Next tick recycles `previous` (ptr_a) into `current` and shifts `ptr_b` into `previous`.
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert_eq!(history.previous.as_ref().unwrap().poses.as_ptr(), ptr_b);
        assert_eq!(history.current.as_ref().unwrap().poses.as_ptr(), ptr_a);

        // Following tick ping-pongs back to the exact same two Vec buffers with zero reallocs.
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert_eq!(history.previous.as_ref().unwrap().poses.as_ptr(), ptr_a);
        assert_eq!(history.current.as_ref().unwrap().poses.as_ptr(), ptr_b);
    }
}
