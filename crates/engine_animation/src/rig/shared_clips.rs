//! Copy-on-write `Arc`-backed storage for `engine.rig@1` clip banks with lazy validation
//! and compiled flat SoA keyframe caches.
use super::{JointTrack, RigClip};
use crate::{Keyframe, SoaTrack};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::{Deref, DerefMut, Index};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

const SAFE_WIRE_F32_LIMIT: f32 = 9_007_199_254_740_992.0_f32;

static NEXT_SHARED_CLIPS_ID: AtomicU64 = AtomicU64::new(1);

#[inline]
fn next_shared_clips_id() -> u64 {
    NEXT_SHARED_CLIPS_ID.fetch_add(1, Ordering::Relaxed)
}

/// Compiled flat SoA keyframe tracks for a single [`RigClip`], parallel to `clip.tracks`.
#[derive(Clone, Debug)]
pub(crate) struct CompiledSoaClip {
    pub(crate) name: Box<str>,
    pub(crate) tracks: Vec<SoaTrack>,
}

/// Compiled flat SoA clip bank parallel to `SharedRigClips` canonical `BTreeMap` iteration order.
#[derive(Clone, Debug, Default)]
pub(crate) struct CompiledSoaClips {
    pub(crate) clips: Vec<CompiledSoaClip>,
}

impl CompiledSoaClips {
    pub(crate) fn compile(clips: &BTreeMap<String, RigClip>) -> Option<Self> {
        let mut out = Vec::with_capacity(clips.len());
        for (name, clip) in clips {
            let mut tracks = Vec::with_capacity(clip.tracks.len());
            for track in &clip.tracks {
                let soa = SoaTrack::from_keyframes(track.property, &track.keys).ok()?;
                tracks.push(soa);
            }
            out.push(CompiledSoaClip {
                name: Box::from(name.as_str()),
                tracks,
            });
        }
        Some(Self { clips: out })
    }
}

struct SharedRigClipsInner {
    id: u64,
    generation: u64,
    clips: BTreeMap<String, RigClip>,
    validated: OnceLock<Result<(), String>>,
    runtime_eligible: OnceLock<bool>,
    track_joints: OnceLock<Box<[String]>>,
    compiled_soa: OnceLock<Option<Arc<CompiledSoaClips>>>,
}

impl SharedRigClipsInner {
    fn new(clips: BTreeMap<String, RigClip>) -> Self {
        Self {
            id: next_shared_clips_id(),
            generation: 0,
            clips,
            validated: OnceLock::new(),
            runtime_eligible: OnceLock::new(),
            track_joints: OnceLock::new(),
            compiled_soa: OnceLock::new(),
        }
    }

    fn new_with_compiled(clips: BTreeMap<String, RigClip>, compiled: CompiledSoaClips) -> Self {
        let compiled_soa = OnceLock::new();
        let _ = compiled_soa.set(Some(Arc::new(compiled)));
        Self {
            id: next_shared_clips_id(),
            generation: 0,
            clips,
            validated: OnceLock::new(),
            runtime_eligible: OnceLock::new(),
            track_joints: OnceLock::new(),
            compiled_soa,
        }
    }

    fn clear_caches(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.validated = OnceLock::new();
        self.runtime_eligible = OnceLock::new();
        self.track_joints = OnceLock::new();
        self.compiled_soa = OnceLock::new();
    }
}

impl Clone for SharedRigClipsInner {
    fn clone(&self) -> Self {
        Self::new(self.clips.clone())
    }
}

fn empty_inner() -> Arc<SharedRigClipsInner> {
    static EMPTY: OnceLock<Arc<SharedRigClipsInner>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(SharedRigClipsInner::new(BTreeMap::new()))))
}

fn compute_runtime_eligible(clips: &BTreeMap<String, RigClip>) -> bool {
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
                value.iter().all(|v| v.abs() < SAFE_WIRE_F32_LIMIT)
            })
        })
    })
}

fn collect_track_joints(clips: &BTreeMap<String, RigClip>) -> Box<[String]> {
    let mut unique = BTreeSet::new();
    for clip in clips.values() {
        for track in &clip.tracks {
            unique.insert(track.joint.as_str());
        }
    }
    unique.into_iter().map(str::to_owned).collect()
}

/// Structurally shared, copy-on-write clip bank for [`super::Rig`].
///
/// Cloning is an O(1) `Arc::clone` with zero keyframe allocations; any mutable
/// borrow through `DerefMut` performs copy-on-write via `Arc::make_mut` and
/// automatically invalidates cached validation, wire-eligibility, and joint-name
/// metadata. Wire JSON serialization is 100% transparent to `BTreeMap<String, RigClip>`.
#[derive(Clone)]
pub struct SharedRigClips(Arc<SharedRigClipsInner>);

impl SharedRigClips {
    pub fn new(clips: BTreeMap<String, RigClip>) -> Self {
        if clips.is_empty() {
            Self(empty_inner())
        } else {
            Self(Arc::new(SharedRigClipsInner::new(clips)))
        }
    }

    pub(crate) fn from_compiled(
        clips: BTreeMap<String, RigClip>,
        compiled: CompiledSoaClips,
    ) -> Self {
        if clips.is_empty() {
            Self(empty_inner())
        } else {
            Self(Arc::new(SharedRigClipsInner::new_with_compiled(
                clips, compiled,
            )))
        }
    }

    /// True when both handles share the exact same underlying allocation.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Process-unique ABA-safe `(allocation_id, mutation_generation)` stamp for O(1)
    /// cache validation in `DenseRigTable`.
    #[inline]
    pub(crate) fn stamp(&self) -> (u64, u64) {
        (self.0.id, self.0.generation)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.clips.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.0.clips.len()
    }

    pub(crate) fn validate_cached(&self) -> Result<(), String> {
        self.0
            .validated
            .get_or_init(|| super::validation::validate_rig_clips(&self.0.clips))
            .clone()
    }

    pub(crate) fn runtime_eligible_cached(&self) -> bool {
        *self
            .0
            .runtime_eligible
            .get_or_init(|| compute_runtime_eligible(&self.0.clips))
    }

    pub(crate) fn track_joints_cached(&self) -> &[String] {
        self.0
            .track_joints
            .get_or_init(|| collect_track_joints(&self.0.clips))
    }

    /// Lazily compile and cache flat SoA keyframe tracks shared across all rigs referencing
    /// this clip bank. Returns `None` only if an authored track has mismatched key dimensions.
    pub(crate) fn compiled_soa_cached(&self) -> Option<Arc<CompiledSoaClips>> {
        self.0
            .compiled_soa
            .get_or_init(|| CompiledSoaClips::compile(&self.0.clips).map(Arc::new))
            .as_ref()
            .map(Arc::clone)
    }
}

impl Default for SharedRigClips {
    fn default() -> Self {
        Self(empty_inner())
    }
}

impl fmt::Debug for SharedRigClips {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.clips.fmt(f)
    }
}

impl PartialEq for SharedRigClips {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.clips == other.0.clips
    }
}

impl PartialEq<BTreeMap<String, RigClip>> for SharedRigClips {
    fn eq(&self, other: &BTreeMap<String, RigClip>) -> bool {
        self.0.clips == *other
    }
}

impl Deref for SharedRigClips {
    type Target = BTreeMap<String, RigClip>;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0.clips
    }
}

impl DerefMut for SharedRigClips {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        let inner = Arc::make_mut(&mut self.0);
        inner.clear_caches();
        &mut inner.clips
    }
}

impl From<BTreeMap<String, RigClip>> for SharedRigClips {
    fn from(clips: BTreeMap<String, RigClip>) -> Self {
        Self::new(clips)
    }
}

impl<const N: usize> From<[(String, RigClip); N]> for SharedRigClips {
    fn from(entries: [(String, RigClip); N]) -> Self {
        Self::new(BTreeMap::from(entries))
    }
}

impl FromIterator<(String, RigClip)> for SharedRigClips {
    fn from_iter<T: IntoIterator<Item = (String, RigClip)>>(iter: T) -> Self {
        Self::new(BTreeMap::from_iter(iter))
    }
}

impl IntoIterator for SharedRigClips {
    type Item = (String, RigClip);
    type IntoIter = std::collections::btree_map::IntoIter<String, RigClip>;

    fn into_iter(self) -> Self::IntoIter {
        match Arc::try_unwrap(self.0) {
            Ok(inner) => inner.clips.into_iter(),
            Err(shared) => shared.clips.clone().into_iter(),
        }
    }
}

impl<'a> IntoIterator for &'a SharedRigClips {
    type Item = (&'a String, &'a RigClip);
    type IntoIter = std::collections::btree_map::Iter<'a, String, RigClip>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.clips.iter()
    }
}

impl<'a> IntoIterator for &'a mut SharedRigClips {
    type Item = (&'a String, &'a mut RigClip);
    type IntoIter = std::collections::btree_map::IterMut<'a, String, RigClip>;

    fn into_iter(self) -> Self::IntoIter {
        self.deref_mut().iter_mut()
    }
}

impl<Q> Index<&Q> for SharedRigClips
where
    String: Borrow<Q>,
    Q: Ord + ?Sized,
{
    type Output = RigClip;

    #[inline]
    fn index(&self, key: &Q) -> &Self::Output {
        &self.0.clips[key]
    }
}

impl Serialize for SharedRigClips {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.clips.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SharedRigClips {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        BTreeMap::<String, RigClip>::deserialize(deserializer).map(Self::new)
    }
}
