//! Opt-in wall-clock observations. Timing never enters authoritative state.
//!
//! Hosts supply a monotonic millisecond clock: native callers normally use an
//! `Instant`, browser callers use `Performance.now`. Keeping the clock at this
//! boundary avoids a platform-dependent clock or browser dependency in gameplay.

use crate::{EngineWorld, WorldValidator};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Fixed capacity of [`TickTimingRing`]. Chosen to cover ~4.25 seconds at 60 Hz
/// while keeping the ring buffer compact and stack-sortable with zero heap allocations.
pub const TICK_TIMING_RING_CAPACITY: usize = 256;

/// Lightweight O(1) dirty-write counters captured at the end of a tick before
/// `finish_tick_dirty()` clears the per-step scratch buffers.
/// Observation only; never enters checkpoints, snapshots, or `state_hash`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TickDirtyStats {
    pub dirty_entities: u32,
    pub dirty_components: u32,
    pub dirty_resources: u16,
    pub structural_changes: u16,
    pub entity_count: u32,
}

/// Compact `Copy` per-tick timing and dirty-write observation stored inside [`TickTimingRing`].
/// Observation only; never enters checkpoints, snapshots, or `state_hash`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TickTimingSample {
    pub tick: u64,
    pub total_us: u32,
    pub systems_us: u32,
    pub validation_us: u32,
    pub presentation_us: u32,
    pub dirty_entities: u32,
    pub dirty_components: u32,
    pub dirty_resources: u16,
    pub structural_changes: u16,
    pub entity_count: u32,
}

/// Rolling percentile and dirty-write summary computed from [`TickTimingRing`] using
/// stack scratch space with zero heap allocations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TickTimingSummary {
    pub sample_count: usize,
    pub p50_total_us: u32,
    pub p95_total_us: u32,
    pub p99_total_us: u32,
    pub max_total_us: u32,
    pub mean_dirty_entities: f64,
    pub p95_dirty_entities: u32,
    pub max_dirty_entities: u32,
    pub mean_dirty_components: f64,
    pub max_dirty_components: u32,
    pub dirty_ratio_p95: f64,
}

/// Fixed-capacity zero-allocation rolling ring buffer of [`TickTimingSample`] entries.
/// Observation only; never enters checkpoints, snapshots, or `state_hash`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickTimingRing {
    samples: [TickTimingSample; TICK_TIMING_RING_CAPACITY],
    head: usize,
    len: usize,
}

impl Default for TickTimingRing {
    fn default() -> Self {
        Self::new()
    }
}

impl TickTimingRing {
    pub const fn new() -> Self {
        Self {
            samples: [TickTimingSample {
                tick: 0,
                total_us: 0,
                systems_us: 0,
                validation_us: 0,
                presentation_us: 0,
                dirty_entities: 0,
                dirty_components: 0,
                dirty_resources: 0,
                structural_changes: 0,
                entity_count: 0,
            }; TICK_TIMING_RING_CAPACITY],
            head: 0,
            len: 0,
        }
    }

    pub const fn capacity(&self) -> usize {
        TICK_TIMING_RING_CAPACITY
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    pub fn push(&mut self, sample: TickTimingSample) {
        self.samples[self.head] = sample;
        self.head = (self.head + 1) % TICK_TIMING_RING_CAPACITY;
        if self.len < TICK_TIMING_RING_CAPACITY {
            self.len += 1;
        }
    }

    pub fn latest(&self) -> Option<TickTimingSample> {
        if self.len == 0 {
            return None;
        }
        let idx = (self.head + TICK_TIMING_RING_CAPACITY - 1) % TICK_TIMING_RING_CAPACITY;
        Some(self.samples[idx])
    }

    /// Iterate recorded samples in chronological order (oldest to newest).
    pub fn iter(&self) -> impl ExactSizeIterator<Item = TickTimingSample> + '_ {
        let start = (self.head + TICK_TIMING_RING_CAPACITY - self.len) % TICK_TIMING_RING_CAPACITY;
        (0..self.len).map(move |offset| self.samples[(start + offset) % TICK_TIMING_RING_CAPACITY])
    }

    /// Summarize recorded samples into percentiles and dirty-write averages using a single
    /// stack scratch array `[u32; TICK_TIMING_RING_CAPACITY]` with zero heap allocations.
    pub fn summary(&self) -> TickTimingSummary {
        let count = self.len;
        if count == 0 {
            return TickTimingSummary::default();
        }
        let mut scratch = [0u32; TICK_TIMING_RING_CAPACITY];

        // 1. Total tick microseconds percentiles.
        for (dst, sample) in scratch[..count].iter_mut().zip(self.iter()) {
            *dst = sample.total_us;
        }
        scratch[..count].sort_unstable();
        let p50_total_us = nearest_rank_u32(&scratch[..count], 50);
        let p95_total_us = nearest_rank_u32(&scratch[..count], 95);
        let p99_total_us = nearest_rank_u32(&scratch[..count], 99);
        let max_total_us = scratch[count - 1];

        // 2. Dirty entities percentiles + dirty entities/components sums and maxima.
        let mut sum_dirty_entities = 0u64;
        let mut sum_dirty_components = 0u64;
        let mut max_dirty_components = 0u32;
        for (dst, sample) in scratch[..count].iter_mut().zip(self.iter()) {
            *dst = sample.dirty_entities;
            sum_dirty_entities += u64::from(sample.dirty_entities);
            sum_dirty_components += u64::from(sample.dirty_components);
            if sample.dirty_components > max_dirty_components {
                max_dirty_components = sample.dirty_components;
            }
        }
        scratch[..count].sort_unstable();
        let p95_dirty_entities = nearest_rank_u32(&scratch[..count], 95);
        let max_dirty_entities = scratch[count - 1];

        // 3. Per-tick dirty entity ratio P95 (scaled in parts-per-million as u32).
        const RATIO_SCALE: u64 = 1_000_000;
        for (dst, sample) in scratch[..count].iter_mut().zip(self.iter()) {
            *dst = if sample.entity_count == 0 {
                0
            } else {
                let ppm = (u64::from(sample.dirty_entities) * RATIO_SCALE)
                    / u64::from(sample.entity_count);
                ppm.min(RATIO_SCALE) as u32
            };
        }
        scratch[..count].sort_unstable();
        let dirty_ratio_p95 =
            f64::from(nearest_rank_u32(&scratch[..count], 95)) / RATIO_SCALE as f64;

        let count_f64 = count as f64;
        TickTimingSummary {
            sample_count: count,
            p50_total_us,
            p95_total_us,
            p99_total_us,
            max_total_us,
            mean_dirty_entities: sum_dirty_entities as f64 / count_f64,
            p95_dirty_entities,
            max_dirty_entities,
            mean_dirty_components: sum_dirty_components as f64 / count_f64,
            max_dirty_components,
            dirty_ratio_p95,
        }
    }
}

#[inline]
fn nearest_rank_u32(sorted: &[u32], percent: usize) -> u32 {
    let rank = (sorted.len() * percent).div_ceil(100);
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[inline]
fn ms_to_us_saturating(ms: f64) -> u32 {
    if !ms.is_finite() || ms <= 0.0 {
        return 0;
    }
    let us = ms * 1000.0 + 0.5;
    if us >= u32::MAX as f64 {
        u32::MAX
    } else {
        us as u32
    }
}

/// Optional child timings. Ordinary profiles read the clock only at phase and system boundaries.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProfileOptions {
    pub restore_validators: bool,
    pub world_validation_stages: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProfileSample {
    pub name: String,
    pub duration_ms: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TickProfile {
    pub tick_before: u64,
    pub tick_after: u64,
    pub total_ms: f64,
    /// Disjoint engine work, excluding scheduled systems and profiling overhead.
    pub phases: Vec<ProfileSample>,
    /// Monotonic elapsed time around each callback, including preemption or blocking.
    pub systems: Vec<ProfileSample>,
    /// Actual callback executions nested inside the restore_validation phase, in registration order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restore_validators: Vec<ProfileSample>,
    /// Stages reached within a full world-validation phase, in execution order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub world_validation_stages: Vec<ProfileSample>,
    pub fault: Option<String>,
    pub failed_phase: Option<String>,
    /// Invalid/nonmonotonic clock readings invalidate timing, never gameplay.
    pub clock_valid: bool,
    /// Entities with at least one dirty component written during this tick.
    #[serde(default)]
    pub dirty_entities: u32,
    /// Component writes / dirty `(entity, component)` entries observed during this tick.
    #[serde(default)]
    pub dirty_components: u32,
    /// Resources mutably borrowed or replaced during this tick.
    #[serde(default)]
    pub dirty_resources: u16,
    /// Structural entity/component changes recorded during this tick.
    #[serde(default)]
    pub structural_changes: u16,
    /// Live entity count in the world at the end of this tick.
    #[serde(default)]
    pub entity_count: u32,
}

/// Validates an injected clock without letting bad measurements affect a run.
/// Consumers must reject timing conclusions when `is_valid()` is false.
pub struct ProfileClock<'a> {
    read: &'a mut dyn FnMut() -> f64,
    previous: Option<f64>,
    valid: bool,
}

impl<'a> ProfileClock<'a> {
    pub fn new(read: &'a mut dyn FnMut() -> f64) -> Self {
        Self {
            read,
            previous: None,
            valid: true,
        }
    }

    pub fn now_ms(&mut self) -> f64 {
        let value = (self.read)();
        if !value.is_finite() || self.previous.is_some_and(|previous| value < previous) {
            self.valid = false;
            return self.previous.unwrap_or(0.);
        }
        self.previous = Some(value);
        value
    }

    pub fn elapsed_ms(&mut self, start: f64) -> f64 {
        let elapsed = self.now_ms() - start;
        if !elapsed.is_finite() || elapsed < 0. {
            self.valid = false;
            0.
        } else {
            elapsed
        }
    }

    pub fn is_valid(&self) -> bool {
        self.valid
    }
}

/// Zero-allocation per-tick wall-clock timer for [`TickTimingRing`].
/// Reads only the host-supplied monotonic clock at major phase boundaries and never allocates.
pub(crate) struct LightweightTickTimer<'a> {
    clock: ProfileClock<'a>,
    start_ms: f64,
    systems_ms: f64,
    validation_ms: f64,
    presentation_ms: f64,
}

impl<'a> LightweightTickTimer<'a> {
    pub(crate) fn new(now_ms: &'a mut dyn FnMut() -> f64) -> Self {
        let mut clock = ProfileClock::new(now_ms);
        let start_ms = clock.now_ms();
        Self {
            clock,
            start_ms,
            systems_ms: 0.0,
            validation_ms: 0.0,
            presentation_ms: 0.0,
        }
    }

    #[inline]
    pub(crate) fn now_ms(&mut self) -> f64 {
        self.clock.now_ms()
    }

    #[inline]
    pub(crate) fn record_systems(&mut self, start_ms: f64) {
        self.systems_ms += self.clock.elapsed_ms(start_ms);
    }

    #[inline]
    pub(crate) fn record_validation(&mut self, start_ms: f64) {
        self.validation_ms += self.clock.elapsed_ms(start_ms);
    }

    #[inline]
    pub(crate) fn record_presentation(&mut self, start_ms: f64) {
        self.presentation_ms += self.clock.elapsed_ms(start_ms);
    }

    pub(crate) fn finish(mut self, tick: u64, dirty: TickDirtyStats) -> Option<TickTimingSample> {
        let total_ms = self.clock.elapsed_ms(self.start_ms);
        if !self.clock.is_valid() {
            return None;
        }
        Some(TickTimingSample {
            tick,
            total_us: ms_to_us_saturating(total_ms),
            systems_us: ms_to_us_saturating(self.systems_ms),
            validation_us: ms_to_us_saturating(self.validation_ms),
            presentation_us: ms_to_us_saturating(self.presentation_ms),
            dirty_entities: dirty.dirty_entities,
            dirty_components: dirty.dirty_components,
            dirty_resources: dirty.dirty_resources,
            structural_changes: dirty.structural_changes,
            entity_count: dirty.entity_count,
        })
    }
}

pub(crate) struct TickProfiler<'a> {
    clock: ProfileClock<'a>,
    start: f64,
    report: TickProfile,
    options: ProfileOptions,
}

impl<'a> TickProfiler<'a> {
    pub(crate) fn new(
        tick: u64,
        now_ms: &'a mut dyn FnMut() -> f64,
        options: ProfileOptions,
    ) -> Self {
        let mut clock = ProfileClock::new(now_ms);
        let start = clock.now_ms();
        Self {
            clock,
            start,
            options,
            report: TickProfile {
                tick_before: tick,
                ..Default::default()
            },
        }
    }

    pub(crate) fn record_dirty_stats(&mut self, dirty: TickDirtyStats) {
        self.report.dirty_entities = dirty.dirty_entities;
        self.report.dirty_components = dirty.dirty_components;
        self.report.dirty_resources = dirty.dirty_resources;
        self.report.structural_changes = dirty.structural_changes;
        self.report.entity_count = dirty.entity_count;
    }

    pub(crate) fn finish(
        mut self,
        tick: u64,
        entity_count: u32,
        result: &Result<(), String>,
    ) -> TickProfile {
        self.report.total_ms = self.clock.elapsed_ms(self.start);
        self.report.clock_valid = self.clock.is_valid();
        self.report.tick_after = tick;
        if self.report.entity_count == 0 {
            self.report.entity_count = entity_count;
        }
        self.report.fault = result.as_ref().err().cloned();
        self.report
    }
}

pub(crate) fn observe_phase<T>(
    profiler: &mut Option<&mut TickProfiler<'_>>,
    name: &str,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    observe(profiler, SampleKind::Phase, name, operation)
}

pub(crate) fn observe_world_validation(
    profiler: &mut Option<&mut TickProfiler<'_>>,
    world: &EngineWorld,
    output: crate::ValidationOutput<'_>,
) -> Result<(), String> {
    observe_nested(profiler, SampleKind::Phase, "world_validation", |parent| {
        world
            .validate_world_inner(parent.filter(|p| p.options.world_validation_stages), output)
            .map(|_| ())
    })
}

pub(crate) fn observe_world_stage<T>(
    profiler: &mut Option<&mut TickProfiler<'_>>,
    name: &str,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    observe(profiler, SampleKind::WorldStage, name, operation)
}

/// Detailed profiles time each attempted callback once. The outer phase uses the
/// same clock as its children and includes their instrumentation overhead.
pub(crate) fn observe_restore_validation(
    profiler: &mut Option<&mut TickProfiler<'_>>,
    validators: &[WorldValidator],
    gates: &[Option<crate::registry::RestoreValidatorGate>],
    stamps: &mut [Option<(u64, u64, u64)>],
    names: &BTreeMap<usize, &'static str>,
    world: &EngineWorld,
) -> Result<(), String> {
    let instance_id = world.world_instance_id();
    let swap_epoch = world.world_swap_epoch();
    let run_one = |index: usize,
                   validate: &WorldValidator,
                   stamp: &mut Option<(u64, u64, u64)>|
     -> Result<(), String> {
        if let Some(Some(gate)) = gates.get(index) {
            let current = (instance_id, swap_epoch, gate(world));
            if *stamp == Some(current) {
                return Ok(());
            }
            validate(world)?;
            *stamp = Some(current);
            Ok(())
        } else {
            validate(world)
        }
    };
    if !profiler
        .as_ref()
        .is_some_and(|p| p.options.restore_validators)
    {
        return observe_phase(profiler, "restore_validation", || {
            for (index, (validate, stamp)) in validators.iter().zip(stamps.iter_mut()).enumerate() {
                run_one(index, validate, stamp)?;
            }
            Ok(())
        });
    }
    observe_nested(
        profiler,
        SampleKind::Phase,
        "restore_validation",
        |parent| {
            let mut parent = parent;
            for (index, (validate, stamp)) in validators.iter().zip(stamps.iter_mut()).enumerate() {
                let fallback;
                let name = match names.get(&index) {
                    Some(name) => *name,
                    None => {
                        fallback = format!("#{index}");
                        &fallback
                    }
                };
                observe(&mut parent, SampleKind::Validator, name, || {
                    run_one(index, validate, stamp)
                })?;
            }
            Ok(())
        },
    )
}

/// A validation phase the policy skipped this step (`docs/validation-policy.md`): recorded
/// as 0 ms, so each phase series keeps one sample per profiled step.
pub(crate) fn skip_phase(profiler: &mut Option<&mut TickProfiler<'_>>, name: &str) {
    if let Some(profiler) = profiler {
        profiler.report.phases.push(ProfileSample {
            name: name.to_owned(),
            duration_ms: 0.,
        });
    }
}

pub(crate) fn observe_system<T>(
    profiler: &mut Option<&mut TickProfiler<'_>>,
    name: &str,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    observe(profiler, SampleKind::System, name, operation)
}

enum SampleKind {
    Phase,
    System,
    Validator,
    WorldStage,
}

/// Both instrumented and ordinary stepping call the same operation exactly once.
fn observe<T>(
    profiler: &mut Option<&mut TickProfiler<'_>>,
    kind: SampleKind,
    name: &str,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    observe_nested(profiler, kind, name, |_| operation())
}

fn observe_nested<T>(
    profiler: &mut Option<&mut TickProfiler<'_>>,
    kind: SampleKind,
    name: &str,
    operation: impl FnOnce(Option<&mut TickProfiler<'_>>) -> Result<T, String>,
) -> Result<T, String> {
    let Some(profiler) = profiler else {
        return operation(None);
    };
    let start = profiler.clock.now_ms();
    let result = operation(Some(profiler));
    let duration_ms = profiler.clock.elapsed_ms(start);
    if result.is_err() {
        profiler.report.failed_phase = Some(name.to_owned());
    }
    let samples = match kind {
        SampleKind::WorldStage => &mut profiler.report.world_validation_stages,
        SampleKind::Validator => &mut profiler.report.restore_validators,
        SampleKind::System => &mut profiler.report.systems,
        SampleKind::Phase => &mut profiler.report.phases,
    };
    samples.push(ProfileSample {
        name: name.to_owned(),
        duration_ms,
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_timing_ring_empty_single_percentiles_and_wraparound() {
        let mut ring = TickTimingRing::new();
        assert!(ring.is_empty());
        assert_eq!(ring.len(), 0);
        assert_eq!(ring.capacity(), TICK_TIMING_RING_CAPACITY);
        assert_eq!(ring.latest(), None);
        assert_eq!(ring.summary(), TickTimingSummary::default());

        // Push 100 samples with deterministic increasing timings and dirty counts.
        for i in 1..=100u32 {
            ring.push(TickTimingSample {
                tick: u64::from(i),
                total_us: i * 10,
                systems_us: i * 5,
                validation_us: i * 2,
                presentation_us: i * 3,
                dirty_entities: i,
                dirty_components: i * 2,
                dirty_resources: 1,
                structural_changes: 0,
                entity_count: 100,
            });
        }
        assert_eq!(ring.len(), 100);
        assert_eq!(ring.latest().unwrap().tick, 100);
        let summary = ring.summary();
        assert_eq!(summary.sample_count, 100);
        assert_eq!(summary.p50_total_us, 500);
        assert_eq!(summary.p95_total_us, 950);
        assert_eq!(summary.p99_total_us, 990);
        assert_eq!(summary.max_total_us, 1000);
        assert!((summary.mean_dirty_entities - 50.5).abs() < 1e-9);
        assert_eq!(summary.p95_dirty_entities, 95);
        assert_eq!(summary.max_dirty_entities, 100);
        assert!((summary.mean_dirty_components - 101.0).abs() < 1e-9);
        assert_eq!(summary.max_dirty_components, 200);
        assert!((summary.dirty_ratio_p95 - 0.95).abs() < 1e-6);

        // Overflow past TICK_TIMING_RING_CAPACITY (256): oldest samples are evicted cleanly.
        let total_pushed = TICK_TIMING_RING_CAPACITY + 40;
        ring.clear();
        assert!(ring.is_empty());
        for i in 1..=(total_pushed as u32) {
            ring.push(TickTimingSample {
                tick: u64::from(i),
                total_us: if i <= 40 { 99_999 } else { 200 },
                systems_us: 100,
                validation_us: 50,
                presentation_us: 50,
                dirty_entities: 4,
                dirty_components: 6,
                dirty_resources: 2,
                structural_changes: 0,
                entity_count: 20,
            });
        }
        assert_eq!(ring.len(), TICK_TIMING_RING_CAPACITY);
        let ticks: Vec<u64> = ring.iter().map(|s| s.tick).collect();
        assert_eq!(ticks.len(), TICK_TIMING_RING_CAPACITY);
        assert_eq!(ticks[0], 41);
        assert_eq!(ticks[TICK_TIMING_RING_CAPACITY - 1], total_pushed as u64);
        let wrapped = ring.summary();
        assert_eq!(wrapped.sample_count, TICK_TIMING_RING_CAPACITY);
        assert_eq!(wrapped.max_total_us, 200);
        assert_eq!(wrapped.p99_total_us, 200);
        assert!((wrapped.dirty_ratio_p95 - 0.2).abs() < 1e-6);
    }

    #[test]
    fn tick_timing_ring_zero_entities_yields_zero_dirty_ratio() {
        let mut ring = TickTimingRing::new();
        ring.push(TickTimingSample {
            tick: 1,
            total_us: 120,
            entity_count: 0,
            ..Default::default()
        });
        let summary = ring.summary();
        assert_eq!(summary.sample_count, 1);
        assert_eq!(summary.dirty_ratio_p95, 0.0);
    }

    #[test]
    fn tick_profile_deserializes_legacy_json_without_dirty_fields() {
        let legacy = serde_json::json!({
            "tick_before": 5,
            "tick_after": 6,
            "total_ms": 0.42,
            "phases": [],
            "systems": [],
            "fault": null,
            "failed_phase": null,
            "clock_valid": true
        });
        let parsed: TickProfile = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.tick_before, 5);
        assert_eq!(parsed.tick_after, 6);
        assert_eq!(parsed.dirty_entities, 0);
        assert_eq!(parsed.dirty_components, 0);
        assert_eq!(parsed.dirty_resources, 0);
        assert_eq!(parsed.structural_changes, 0);
        assert_eq!(parsed.entity_count, 0);
    }

    #[test]
    fn lightweight_tick_timer_discards_non_monotonic_clock() {
        let mut readings = [5.0, 4.0, 6.0].into_iter();
        let mut clock = || readings.next().unwrap_or(6.0);
        let mut timer = LightweightTickTimer::new(&mut clock);
        let start = timer.now_ms();
        timer.record_systems(start);
        assert_eq!(timer.finish(1, TickDirtyStats::default()), None);
    }
}
