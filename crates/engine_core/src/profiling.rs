//! Opt-in wall-clock observations. Timing never enters authoritative state.
//!
//! Hosts supply a monotonic millisecond clock: native callers normally use an
//! `Instant`, browser callers use `Performance.now`. Keeping the clock at this
//! boundary avoids a platform-dependent clock or browser dependency in gameplay.

use serde::{Deserialize, Serialize};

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
    pub fault: Option<String>,
    pub failed_phase: Option<String>,
    /// Invalid/nonmonotonic clock readings invalidate timing, never gameplay.
    pub clock_valid: bool,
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

pub(crate) struct TickProfiler<'a> {
    clock: ProfileClock<'a>,
    start: f64,
    report: TickProfile,
}

impl<'a> TickProfiler<'a> {
    pub(crate) fn new(tick: u64, now_ms: &'a mut dyn FnMut() -> f64) -> Self {
        let mut clock = ProfileClock::new(now_ms);
        let start = clock.now_ms();
        Self {
            clock,
            start,
            report: TickProfile {
                tick_before: tick,
                ..Default::default()
            },
        }
    }

    pub(crate) fn finish(mut self, tick: u64, result: &Result<(), String>) -> TickProfile {
        self.report.total_ms = self.clock.elapsed_ms(self.start);
        self.report.clock_valid = self.clock.is_valid();
        self.report.tick_after = tick;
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
}

/// Both instrumented and ordinary stepping call the same operation exactly once.
fn observe<T>(
    profiler: &mut Option<&mut TickProfiler<'_>>,
    kind: SampleKind,
    name: &str,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let Some(profiler) = profiler else {
        return operation();
    };
    let start = profiler.clock.now_ms();
    let result = operation();
    let duration_ms = profiler.clock.elapsed_ms(start);
    if result.is_err() {
        profiler.report.failed_phase = Some(name.to_owned());
    }
    let samples = match kind {
        SampleKind::System => &mut profiler.report.systems,
        SampleKind::Phase => &mut profiler.report.phases,
    };
    samples.push(ProfileSample {
        name: name.to_owned(),
        duration_ms,
    });
    result
}
