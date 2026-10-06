//! Bounded opt-in CPU telemetry; deliberately absent from simulation identities.
use engine_core::TickProfile;
use engine_runtime::session::SessionStepProfile;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
const WINDOW: usize = 240;
const MAX_SERIES: usize = 128;

#[derive(Default)]
struct Series {
    observed: u64,
    total_ms: f64,
    maximum_ms: f64,
    samples: VecDeque<f64>,
}
impl Series {
    fn push(&mut self, value: f64) {
        self.observed = self.observed.saturating_add(1);
        self.total_ms += value;
        self.maximum_ms = self.maximum_ms.max(value);
        if self.samples.len() == WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back(value);
    }
    fn summary(&self) -> Summary {
        let mut sorted: Vec<_> = self.samples.iter().copied().collect();
        sorted.sort_by(f64::total_cmp);
        let count = sorted.len();
        let rank = |percent: usize| sorted[(count * percent).div_ceil(100).saturating_sub(1)];
        Summary {
            observed: self.observed,
            retained: count,
            cumulative_total_ms: self.total_ms,
            cumulative_mean_ms: self.total_ms / self.observed as f64,
            cumulative_max_ms: self.maximum_ms,
            mean_ms: sorted.iter().sum::<f64>() / count as f64,
            p50_ms: rank(50),
            p95_ms: rank(95),
            max_ms: sorted[count - 1],
        }
    }
}
#[derive(Serialize)]
struct Summary {
    observed: u64,
    retained: usize,
    cumulative_total_ms: f64,
    cumulative_mean_ms: f64,
    cumulative_max_ms: f64,
    mean_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
    max_ms: f64,
}

#[derive(Default)]
pub(crate) struct RuntimeProfiler {
    pub enabled: bool,
    observations: u64,
    tick_attempts: u64,
    completed_ticks: u64,
    invalid_clocks: u64,
    faults: u64,
    dropped_series: u64,
    series: BTreeMap<String, Series>,
}
impl RuntimeProfiler {
    pub fn reset(&mut self) {
        let enabled = self.enabled;
        *self = Self {
            enabled,
            ..Self::default()
        };
    }
    fn record(&mut self, name: String, duration: f64) {
        if !duration.is_finite() || duration < 0. {
            return;
        }
        if name.len() > 192 || (!self.series.contains_key(&name) && self.series.len() == MAX_SERIES)
        {
            self.dropped_series = self.dropped_series.saturating_add(1);
            return;
        }
        self.series.entry(name).or_default().push(duration);
    }
    fn tick_samples(&mut self, profile: &TickProfile) {
        self.record("tick.total".into(), profile.total_ms);
        for sample in &profile.phases {
            self.record(format!("phase.{}", sample.name), sample.duration_ms);
        }
        for sample in &profile.systems {
            self.record(format!("system.{}", sample.name), sample.duration_ms);
        }
    }
    fn count(&mut self, valid: bool, fault: bool, tick: Option<&TickProfile>) {
        self.observations = self.observations.saturating_add(1);
        self.faults = self.faults.saturating_add(u64::from(fault));
        self.invalid_clocks = self.invalid_clocks.saturating_add(u64::from(!valid));
        if let Some(tick) = tick {
            self.tick_attempts = self.tick_attempts.saturating_add(1);
            self.completed_ticks = self
                .completed_ticks
                .saturating_add(tick.tick_after.saturating_sub(tick.tick_before));
        }
    }
    pub fn tick(&mut self, profile: TickProfile) {
        self.count(profile.clock_valid, profile.fault.is_some(), Some(&profile));
        if profile.clock_valid {
            self.tick_samples(&profile);
        }
    }
    pub fn session(&mut self, profile: SessionStepProfile) {
        let valid =
            profile.clock_valid && profile.tick.as_ref().is_none_or(|tick| tick.clock_valid);
        let fault = profile.fault.is_some()
            || profile
                .tick
                .as_ref()
                .is_some_and(|tick| tick.fault.is_some());
        self.count(valid, fault, profile.tick.as_ref());
        if !valid {
            return;
        }
        self.record("session.total".into(), profile.total_ms);
        self.record("session.admission".into(), profile.admission_ms);
        self.record("session.context".into(), profile.context_ms);
        self.record(
            "session.transition_prepare".into(),
            profile.transition_prepare_ms,
        );
        if let Some(tick) = profile.tick {
            self.tick_samples(&tick);
        }
    }
    /// Build the bounded report once; bindings add cheap identity fields before
    /// the single final JSON serialization.
    pub fn report(&self) -> serde_json::Value {
        let summaries: BTreeMap<_, _> = self
            .series
            .iter()
            .map(|(name, values)| (name, values.summary()))
            .collect();
        serde_json::json!({
            "enabled": self.enabled,
            "clock": "performance.now",
            "scope": "Monotonic elapsed around CPU work including preemption; not process CPU accounting, GPU duration or physical presentation",
            "aggregate_scope": "Current Wasm owner since construction or reset; may include prior scenes in this owner",
            "sample_capacity_per_series": WINDOW,
            "series_capacity": MAX_SERIES,
            "quantiles": "nearest-rank over retained samples",
            "cumulative_scope": "All valid observations since reset; quantiles and unprefixed mean/max describe retained window",
            "observed_steps": self.observations,
            "observed_ticks": self.tick_attempts,
            "completed_ticks": self.completed_ticks,
            "invalid_clocks": self.invalid_clocks,
            "faults": self.faults,
            "dropped_series": self.dropped_series,
            "series": summaries
        })
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    // Global Performance exists in browsers and Node. Do not require a DOM Window.
    #[wasm_bindgen::prelude::wasm_bindgen(catch, js_namespace = performance, js_name = now)]
    fn performance_now() -> Result<f64, wasm_bindgen::JsValue>;
}
pub(crate) fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        performance_now().unwrap_or(f64::NAN)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        f64::NAN
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rings_are_bounded_and_invalid_clocks_do_not_pollute_quantiles() {
        let mut profiler = RuntimeProfiler {
            enabled: true,
            ..Default::default()
        };
        for value in 0..300 {
            profiler.tick(TickProfile {
                total_ms: value as f64,
                clock_valid: true,
                ..Default::default()
            });
        }
        profiler.tick(TickProfile {
            total_ms: 9000.,
            clock_valid: false,
            ..Default::default()
        });
        let report = profiler.report();
        assert_eq!(report["observed_ticks"], 301);
        assert_eq!(report["invalid_clocks"], 1);
        assert_eq!(report["series"]["tick.total"]["retained"], 240);
        assert_eq!(report["series"]["tick.total"]["p50_ms"], 179.);
        assert_eq!(report["series"]["tick.total"]["max_ms"], 299.);
        assert_eq!(report["series"]["tick.total"]["observed"], 300);
        assert_eq!(
            report["series"]["tick.total"]["cumulative_total_ms"],
            44850.
        );
        assert_eq!(report["series"]["tick.total"]["cumulative_mean_ms"], 149.5);
        profiler.reset();
        assert!(profiler.enabled);
        assert!(profiler.series.is_empty());
    }
    #[test]
    fn distinct_series_and_names_cannot_grow_without_bound() {
        let mut profiler = RuntimeProfiler::default();
        for value in 0..1000 {
            profiler.record(format!("system.{value}"), 1.);
        }
        profiler.record("x".repeat(193), 1.);
        assert_eq!(profiler.series.len(), MAX_SERIES);
        assert_eq!(profiler.dropped_series, 873);
    }
    #[test]
    fn late_session_fault_and_nested_invalid_clock_count_once_per_step() {
        let mut profiler = RuntimeProfiler::default();
        profiler.session(SessionStepProfile {
            clock_valid: true,
            fault: Some("Candidate preparation rejected".into()),
            tick: Some(TickProfile {
                tick_before: 0,
                tick_after: 1,
                clock_valid: true,
                ..Default::default()
            }),
            ..Default::default()
        });
        assert_eq!(profiler.observations, 1);
        assert_eq!(profiler.faults, 1);
        assert_eq!(profiler.completed_ticks, 1);
        profiler.session(SessionStepProfile {
            clock_valid: false,
            tick: Some(TickProfile {
                clock_valid: false,
                ..Default::default()
            }),
            ..Default::default()
        });
        assert_eq!(profiler.invalid_clocks, 1);
        assert_eq!(profiler.series["tick.total"].observed, 1);
        assert_eq!(profiler.series["session.total"].observed, 1);
        profiler.session(SessionStepProfile {
            clock_valid: true,
            fault: Some("Admission rejected".into()),
            ..Default::default()
        });
        assert_eq!(profiler.observations, 3);
        assert_eq!(profiler.faults, 2);
        assert_eq!(profiler.tick_attempts, 2);
    }
}
