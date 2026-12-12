//! Opt-in wall-clock observations. Timing never enters authoritative state.
//!
//! Hosts supply a monotonic millisecond clock: native callers normally use an
//! `Instant`, browser callers use `Performance.now`. Keeping the clock at this
//! boundary avoids a platform-dependent clock or browser dependency in gameplay.

use crate::{EngineWorld, WorldValidator};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    names: &BTreeMap<usize, &'static str>,
    world: &EngineWorld,
) -> Result<(), String> {
    if !profiler
        .as_ref()
        .is_some_and(|p| p.options.restore_validators)
    {
        return observe_phase(profiler, "restore_validation", || {
            validators.iter().try_for_each(|validate| validate(world))
        });
    }
    observe_nested(
        profiler,
        SampleKind::Phase,
        "restore_validation",
        |parent| {
            let mut parent = parent;
            for (index, validate) in validators.iter().enumerate() {
                let fallback;
                let name = match names.get(&index) {
                    Some(name) => *name,
                    None => {
                        fallback = format!("#{index}");
                        &fallback
                    }
                };
                observe(&mut parent, SampleKind::Validator, name, || validate(world))?;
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
