//! Cohort-indexed Structure-of-Arrays (SoA) live particle pool.
//!
//! Particles spawned in the same burst share a single deduplicated `ParticleCohort`
//! holding `(born_tick, born_elapsed_ticks, birth_frame)` instead of duplicating an
//! 80-byte birth record in every live particle. Collision motion is stored densely
//! only for colliding emitters (`ParticleMotionStorage::None` allocates 0 bytes for
//! non-colliding emitters).
//!
//! Wire serde (`Serialize`/`Deserialize`) is 100% bit-identical to `Vec<Particle>`.
use super::{Particle, ParticleMotion};
use serde::de::{SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

#[derive(Clone, Debug)]
pub(crate) struct ParticleCohort {
    pub(crate) born_tick: u64,
    pub(crate) born_elapsed_ticks: u64,
    pub(crate) birth_frame: [[f32; 4]; 4],
}

#[inline]
fn frame_bits_eq(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> bool {
    for col in 0..4 {
        for row in 0..4 {
            if a[col][row].to_bits() != b[col][row].to_bits() {
                return false;
            }
        }
    }
    true
}

#[derive(Clone, Debug, Default)]
pub(crate) enum ParticleMotionStorage {
    #[default]
    None,
    Dense(Vec<ParticleMotion>),
    Sparse(Vec<Option<ParticleMotion>>),
}

impl ParticleMotionStorage {
    #[inline]
    fn get(&self, index: usize) -> Option<&ParticleMotion> {
        match self {
            Self::None => None,
            Self::Dense(motions) => motions.get(index),
            Self::Sparse(motions) => motions.get(index).and_then(Option::as_ref),
        }
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut ParticleMotion> {
        match self {
            Self::None => None,
            Self::Dense(motions) => motions.get_mut(index),
            Self::Sparse(motions) => motions.get_mut(index).and_then(Option::as_mut),
        }
    }

    fn reserve(&mut self, additional: usize) {
        match self {
            Self::None => {}
            Self::Dense(motions) => motions.reserve(additional),
            Self::Sparse(motions) => motions.reserve(additional),
        }
    }

    fn push(&mut self, existing_len: usize, motion: Option<ParticleMotion>) {
        match (self, motion) {
            (Self::None, None) => {}
            (slot @ Self::None, Some(m)) => {
                if existing_len == 0 {
                    *slot = Self::Dense(vec![m]);
                } else {
                    let mut sparse = Vec::with_capacity(existing_len + 1);
                    sparse.resize(existing_len, None);
                    sparse.push(Some(m));
                    *slot = Self::Sparse(sparse);
                }
            }
            (Self::Dense(motions), Some(m)) => motions.push(m),
            (slot @ Self::Dense(_), None) => {
                let prev = match std::mem::take(slot) {
                    Self::Dense(v) => v,
                    _ => unreachable!(),
                };
                let mut sparse = Vec::with_capacity(prev.len() + 1);
                sparse.extend(prev.into_iter().map(Some));
                sparse.push(None);
                *slot = Self::Sparse(sparse);
            }
            (Self::Sparse(motions), m) => motions.push(m),
        }
    }

    fn clear(&mut self) {
        match self {
            Self::None => {}
            Self::Dense(motions) => motions.clear(),
            Self::Sparse(_) => *self = Self::None,
        }
    }

    #[inline]
    fn has_allocated_storage(&self) -> bool {
        match self {
            Self::None => false,
            Self::Dense(v) => v.capacity() > 0,
            Self::Sparse(v) => v.capacity() > 0,
        }
    }
}

/// Cohort-indexed Structure-of-Arrays container for live particles.
///
/// Serializes and deserializes identically to `Vec<Particle>` on the wire.
#[derive(Clone, Debug, Default)]
pub struct ParticlePool {
    pub(crate) serial: Vec<u32>,
    pub(crate) age_ticks: Vec<u32>,
    pub(crate) lifetime_ticks: Vec<u32>,
    pub(crate) cohort_idx: Vec<u32>,
    pub(crate) cohorts: Vec<ParticleCohort>,
    pub(crate) motions: ParticleMotionStorage,
}

impl ParticlePool {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.serial.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.serial.is_empty()
    }

    pub fn clear(&mut self) {
        self.serial.clear();
        self.age_ticks.clear();
        self.lifetime_ticks.clear();
        self.cohort_idx.clear();
        self.cohorts.clear();
        self.motions.clear();
    }

    pub fn reserve(&mut self, additional: usize) {
        self.serial.reserve(additional);
        self.age_ticks.reserve(additional);
        self.lifetime_ticks.reserve(additional);
        self.cohort_idx.reserve(additional);
        self.motions.reserve(additional);
    }

    pub fn reserve_with_motion(&mut self, additional: usize) {
        self.serial.reserve(additional);
        self.age_ticks.reserve(additional);
        self.lifetime_ticks.reserve(additional);
        self.cohort_idx.reserve(additional);
        match &mut self.motions {
            ParticleMotionStorage::None if self.serial.is_empty() => {
                self.motions = ParticleMotionStorage::Dense(Vec::with_capacity(additional));
            }
            _ => self.motions.reserve(additional),
        }
    }

    /// Number of deduplicated birth cohorts currently retained in this pool.
    #[inline]
    pub fn cohort_count(&self) -> usize {
        self.cohorts.len()
    }

    /// Returns true if per-particle motion storage is allocated (colliding/sparse pools).
    #[inline]
    pub fn has_motion_storage(&self) -> bool {
        self.motions.has_allocated_storage()
    }

    /// Contiguous slice of live particle serials in ascending order.
    #[inline]
    pub fn serials(&self) -> &[u32] {
        &self.serial
    }

    /// Borrow the optional physical motion of particle `index` without copying.
    #[inline]
    pub fn motion(&self, index: usize) -> Option<&ParticleMotion> {
        self.motions.get(index)
    }

    /// Materialize an owned `Particle` record at `index`.
    #[inline]
    pub fn get(&self, index: usize) -> Option<Particle> {
        let serial = *self.serial.get(index)?;
        let cohort = &self.cohorts[self.cohort_idx[index] as usize];
        Some(Particle {
            serial,
            born_tick: cohort.born_tick,
            born_elapsed_ticks: cohort.born_elapsed_ticks,
            age_ticks: self.age_ticks[index],
            lifetime_ticks: self.lifetime_ticks[index],
            motion: self.motions.get(index).cloned(),
            birth_frame: cohort.birth_frame,
        })
    }

    /// Borrow the cohort metadata for particle `index`.
    #[inline]
    pub(crate) fn cohort_of(&self, index: usize) -> &ParticleCohort {
        &self.cohorts[self.cohort_idx[index] as usize]
    }

    /// Intern a `(born_tick, born_elapsed_ticks, birth_frame)` cohort using bit-exact
    /// float equality so `-0.0` / `+0.0` and NaN payloads round-trip identically.
    pub(crate) fn intern_cohort(
        &mut self,
        born_tick: u64,
        born_elapsed_ticks: u64,
        birth_frame: [[f32; 4]; 4],
    ) -> u32 {
        if let Some(last) = self.cohorts.last()
            && last.born_tick == born_tick
            && last.born_elapsed_ticks == born_elapsed_ticks
            && frame_bits_eq(&last.birth_frame, &birth_frame)
        {
            return (self.cohorts.len() - 1) as u32;
        }
        // Check a bounded tail window for interleaved bursts on the same tick.
        let tail_start = self.cohorts.len().saturating_sub(8);
        for idx in (tail_start..self.cohorts.len().saturating_sub(1)).rev() {
            let c = &self.cohorts[idx];
            if c.born_tick == born_tick
                && c.born_elapsed_ticks == born_elapsed_ticks
                && frame_bits_eq(&c.birth_frame, &birth_frame)
            {
                return idx as u32;
            }
        }
        let idx = self.cohorts.len() as u32;
        self.cohorts.push(ParticleCohort {
            born_tick,
            born_elapsed_ticks,
            birth_frame,
        });
        idx
    }

    /// Push a single particle using an already-interned cohort index.
    #[inline]
    pub(crate) fn push_with_cohort(
        &mut self,
        serial: u32,
        age_ticks: u32,
        lifetime_ticks: u32,
        cohort: u32,
        motion: Option<ParticleMotion>,
    ) {
        let existing_len = self.serial.len();
        self.serial.push(serial);
        self.age_ticks.push(age_ticks);
        self.lifetime_ticks.push(lifetime_ticks);
        self.cohort_idx.push(cohort);
        self.motions.push(existing_len, motion);
    }

    /// Push a wire `Particle` record, interning its cohort automatically.
    pub fn push(&mut self, particle: Particle) {
        let cohort = self.intern_cohort(
            particle.born_tick,
            particle.born_elapsed_ticks,
            particle.birth_frame,
        );
        self.push_with_cohort(
            particle.serial,
            particle.age_ticks,
            particle.lifetime_ticks,
            cohort,
            particle.motion,
        );
    }

    /// Compact all SoA arrays in place, removing every particle with `age_ticks >= lifetime_ticks`,
    /// and garbage-collect unreferenced birth cohorts. Returns the number of expired particles.
    pub(crate) fn retain_alive(&mut self) -> usize {
        let len = self.serial.len();
        let mut write = 0usize;
        match &mut self.motions {
            ParticleMotionStorage::None => {
                for read in 0..len {
                    if self.age_ticks[read] < self.lifetime_ticks[read] {
                        if write != read {
                            self.serial[write] = self.serial[read];
                            self.age_ticks[write] = self.age_ticks[read];
                            self.lifetime_ticks[write] = self.lifetime_ticks[read];
                            self.cohort_idx[write] = self.cohort_idx[read];
                        }
                        write += 1;
                    }
                }
            }
            ParticleMotionStorage::Dense(motions) => {
                for read in 0..len {
                    if self.age_ticks[read] < self.lifetime_ticks[read] {
                        if write != read {
                            self.serial[write] = self.serial[read];
                            self.age_ticks[write] = self.age_ticks[read];
                            self.lifetime_ticks[write] = self.lifetime_ticks[read];
                            self.cohort_idx[write] = self.cohort_idx[read];
                            motions.swap(write, read);
                        }
                        write += 1;
                    }
                }
                motions.truncate(write);
            }
            ParticleMotionStorage::Sparse(motions) => {
                for read in 0..len {
                    if self.age_ticks[read] < self.lifetime_ticks[read] {
                        if write != read {
                            self.serial[write] = self.serial[read];
                            self.age_ticks[write] = self.age_ticks[read];
                            self.lifetime_ticks[write] = self.lifetime_ticks[read];
                            self.cohort_idx[write] = self.cohort_idx[read];
                            motions.swap(write, read);
                        }
                        write += 1;
                    }
                }
                motions.truncate(write);
            }
        }
        let expired = len - write;
        if expired == 0 {
            return 0;
        }
        self.serial.truncate(write);
        self.age_ticks.truncate(write);
        self.lifetime_ticks.truncate(write);
        self.cohort_idx.truncate(write);
        if write == 0 {
            self.cohorts.clear();
            if matches!(self.motions, ParticleMotionStorage::Sparse(_)) {
                self.motions = ParticleMotionStorage::None;
            }
        } else {
            self.compact_cohorts();
        }
        expired
    }

    fn compact_cohorts(&mut self) {
        let num_cohorts = self.cohorts.len();
        if num_cohorts <= 1 {
            return;
        }
        const STACK_CAP: usize = 64;
        let mut stack_used = [0u32; STACK_CAP];
        let mut heap_used;
        let remap: &mut [u32] = if num_cohorts <= STACK_CAP {
            stack_used[..num_cohorts].fill(u32::MAX);
            &mut stack_used[..num_cohorts]
        } else {
            heap_used = vec![u32::MAX; num_cohorts];
            &mut heap_used
        };

        for &c_idx in &self.cohort_idx {
            remap[c_idx as usize] = 0;
        }

        let mut new_len = 0u32;
        for (old_idx, slot) in remap.iter_mut().enumerate().take(num_cohorts) {
            if *slot != u32::MAX {
                *slot = new_len;
                if (new_len as usize) != old_idx {
                    self.cohorts.swap(new_len as usize, old_idx);
                }
                new_len += 1;
            }
        }
        if (new_len as usize) == num_cohorts {
            return;
        }
        self.cohorts.truncate(new_len as usize);
        for c_idx in &mut self.cohort_idx {
            *c_idx = remap[*c_idx as usize];
        }
    }

    /// Iterate over all live particles as materialized `Particle` values.
    #[inline]
    pub fn iter(&self) -> ParticlePoolIter<'_> {
        ParticlePoolIter {
            pool: self,
            front: 0,
            back: self.serial.len(),
        }
    }

    /// Collect all live particles into a `Vec<Particle>`.
    pub fn to_vec(&self) -> Vec<Particle> {
        self.iter().collect()
    }
}

pub struct ParticlePoolIter<'a> {
    pool: &'a ParticlePool,
    front: usize,
    back: usize,
}

impl Iterator for ParticlePoolIter<'_> {
    type Item = Particle;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.front >= self.back {
            return None;
        }
        let idx = self.front;
        self.front += 1;
        self.pool.get(idx)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.back - self.front;
        (remaining, Some(remaining))
    }
}

impl DoubleEndedIterator for ParticlePoolIter<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.front >= self.back {
            return None;
        }
        self.back -= 1;
        self.pool.get(self.back)
    }
}

impl ExactSizeIterator for ParticlePoolIter<'_> {}

impl<'a> IntoIterator for &'a ParticlePool {
    type Item = Particle;
    type IntoIter = ParticlePoolIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl From<Vec<Particle>> for ParticlePool {
    fn from(particles: Vec<Particle>) -> Self {
        let mut pool = Self::new();
        pool.reserve(particles.len());
        for p in particles {
            pool.push(p);
        }
        pool
    }
}

impl FromIterator<Particle> for ParticlePool {
    fn from_iter<T: IntoIterator<Item = Particle>>(iter: T) -> Self {
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        let mut pool = Self::new();
        pool.reserve(lower);
        for p in iter {
            pool.push(p);
        }
        pool
    }
}

impl PartialEq for ParticlePool {
    fn eq(&self, other: &Self) -> bool {
        if self.serial != other.serial
            || self.age_ticks != other.age_ticks
            || self.lifetime_ticks != other.lifetime_ticks
        {
            return false;
        }
        for i in 0..self.serial.len() {
            if self.motions.get(i) != other.motions.get(i) {
                return false;
            }
            let ca = &self.cohorts[self.cohort_idx[i] as usize];
            let cb = &other.cohorts[other.cohort_idx[i] as usize];
            if ca.born_tick != cb.born_tick
                || ca.born_elapsed_ticks != cb.born_elapsed_ticks
                || ca.birth_frame != cb.birth_frame
            {
                return false;
            }
        }
        true
    }
}

impl PartialEq<[Particle]> for ParticlePool {
    fn eq(&self, other: &[Particle]) -> bool {
        if self.len() != other.len() {
            return false;
        }
        for (i, rhs) in other.iter().enumerate() {
            let cohort = &self.cohorts[self.cohort_idx[i] as usize];
            if self.serial[i] != rhs.serial
                || cohort.born_tick != rhs.born_tick
                || cohort.born_elapsed_ticks != rhs.born_elapsed_ticks
                || self.age_ticks[i] != rhs.age_ticks
                || self.lifetime_ticks[i] != rhs.lifetime_ticks
                || self.motions.get(i) != rhs.motion.as_ref()
                || cohort.birth_frame != rhs.birth_frame
            {
                return false;
            }
        }
        true
    }
}

impl PartialEq<Vec<Particle>> for ParticlePool {
    fn eq(&self, other: &Vec<Particle>) -> bool {
        self == other.as_slice()
    }
}

/// Zero-copy wire serializer mirror of `Particle` preserving exact field order.
#[derive(Serialize)]
struct ParticleWireRef<'a> {
    serial: u32,
    born_tick: u64,
    born_elapsed_ticks: u64,
    age_ticks: u32,
    lifetime_ticks: u32,
    motion: Option<&'a ParticleMotion>,
    birth_frame: &'a [[f32; 4]; 4],
}

impl Serialize for ParticlePool {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = self.serial.len();
        let mut seq = serializer.serialize_seq(Some(len))?;
        for i in 0..len {
            let cohort = &self.cohorts[self.cohort_idx[i] as usize];
            let wire = ParticleWireRef {
                serial: self.serial[i],
                born_tick: cohort.born_tick,
                born_elapsed_ticks: cohort.born_elapsed_ticks,
                age_ticks: self.age_ticks[i],
                lifetime_ticks: self.lifetime_ticks[i],
                motion: self.motions.get(i),
                birth_frame: &cohort.birth_frame,
            };
            seq.serialize_element(&wire)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for ParticlePool {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PoolVisitor;

        impl<'de> Visitor<'de> for PoolVisitor {
            type Value = ParticlePool;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a sequence of particles")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut pool = ParticlePool::new();
                if let Some(hint) = seq.size_hint() {
                    // Bound preallocation to avoid OOM on untrusted size hints.
                    pool.reserve(hint.min(super::MAX_PARTICLES_PER_EMITTER as usize));
                }
                while let Some(particle) = seq.next_element::<Particle>()? {
                    pool.push(particle);
                }
                Ok(pool)
            }
        }

        deserializer.deserialize_seq(PoolVisitor)
    }
}
