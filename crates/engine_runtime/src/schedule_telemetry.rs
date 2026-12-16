//! Deterministic ECS `StagePlan` schedule telemetry for profiling and inspection.
//!
//! Reconstructs `engine_core::StagePlan` from registered system descriptors (or
//! live `Engine` instances) on both native and `wasm32`, surfacing deterministic
//! wave counts, parallel wave counts, max wave width, per-wave system lists,
//! pairwise conflict summaries, and observed live parallel execution counters.

use engine_core::{Engine, ParallelWaveStats, SystemDescriptor, system_access::StagePlan};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One deterministic conflict-free execution wave produced by `StagePlan::parallel_waves()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleWaveSummary {
    pub wave: usize,
    pub width: usize,
    pub systems: Vec<String>,
}

/// Pairwise access conflict preventing two systems from sharing a parallel wave.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleConflictSummary {
    pub first: String,
    pub second: String,
    pub targets: Vec<String>,
}

/// Observed runtime parallel wave execution counters from `Engine::parallel_wave_stats()`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParallelExecutionSummary {
    pub waves_executed: u64,
    pub parallel_waves_run: u64,
    pub systems_run_in_parallel: u64,
}

impl From<ParallelWaveStats> for ParallelExecutionSummary {
    fn from(stats: ParallelWaveStats) -> Self {
        Self {
            waves_executed: stats.waves_executed as u64,
            parallel_waves_run: stats.parallel_waves_run as u64,
            systems_run_in_parallel: stats.systems_run_in_parallel as u64,
        }
    }
}

/// Compact serializable summary of a stage's parallel execution plan and conflicts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageScheduleSummary {
    pub total_systems: usize,
    pub waves_count: usize,
    pub parallel_waves_count: usize,
    pub max_wave_width: usize,
    pub waves: Vec<ScheduleWaveSummary>,
    pub conflicts: Vec<ScheduleConflictSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_execution: Option<ParallelExecutionSummary>,
}

/// Summarizes an already constructed `StagePlan`.
pub fn summarize_stage_plan(plan: &StagePlan) -> StageScheduleSummary {
    let raw_waves = plan.parallel_waves();
    let waves_count = raw_waves.len();
    let mut parallel_waves_count = 0usize;
    let mut max_wave_width = 0usize;
    let mut waves = Vec::with_capacity(waves_count);
    for (wave_index, wave) in raw_waves.into_iter().enumerate() {
        let width = wave.systems.len();
        if width > 1 {
            parallel_waves_count += 1;
        }
        if width > max_wave_width {
            max_wave_width = width;
        }
        waves.push(ScheduleWaveSummary {
            wave: wave_index,
            width,
            systems: wave.systems,
        });
    }
    let conflicts = plan
        .conflicts()
        .into_iter()
        .map(|conflict| ScheduleConflictSummary {
            first: conflict.first,
            second: conflict.second,
            targets: conflict.targets,
        })
        .collect();

    StageScheduleSummary {
        total_systems: plan.len(),
        waves_count,
        parallel_waves_count,
        max_wave_width,
        waves,
        conflicts,
        parallel_execution: None,
    }
}

/// Reconstructs `StagePlan` from a catalog `"systems"` JSON array and summarizes it.
pub fn summarize_catalog_systems(systems: &Value) -> Result<StageScheduleSummary, String> {
    let entries = systems
        .as_array()
        .ok_or_else(|| "Catalog systems field must be a JSON array".to_string())?;
    let mut plan = StagePlan::new();
    for entry in entries {
        let mut raw = entry.clone();
        let mode = raw
            .as_object_mut()
            .and_then(|obj| obj.remove("access_enforcement"))
            .and_then(|v| v.as_str().map(str::to_owned));
        let descriptor: SystemDescriptor = serde_json::from_value(raw)
            .map_err(|e| format!("Invalid catalog system descriptor: {e}"))?;
        match mode.as_deref() {
            Some("parallel") => {
                plan.push_parallel(descriptor);
            }
            Some("checked") => {
                plan.push_checked(descriptor);
            }
            _ => {
                plan.push_trusted(descriptor);
            }
        }
    }
    Ok(summarize_stage_plan(&plan))
}

/// Summarizes a live `Engine`'s tick `StagePlan` and attaches observed parallel execution stats.
pub fn summarize_engine_schedule(engine: &Engine) -> Result<StageScheduleSummary, String> {
    let catalog = engine.catalog();
    let mut summary = summarize_catalog_systems(&catalog["systems"])?;
    summary.parallel_execution = Some(ParallelExecutionSummary::from(engine.parallel_wave_stats()));
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState, Transform};
    use serde_json::json;

    #[test]
    fn summarize_engine_schedule_reports_parallel_waves_and_conflicts() {
        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "e7920000-0000-4000-8000-000000000000",
            "label": "Schedule telemetry fixture",
            "entities": {
                "e7920000-0000-4000-8000-000000000001": {
                    "label": "Probe",
                    "components": {
                        "engine.transform3d@1": Transform::default()
                    }
                }
            }
        }))
        .unwrap();

        let mut builder = EngineBuilder::new();
        builder
            .add_parallel_system(
                SystemDescriptor::new("game.observe_a").reads("engine.transform3d@1"),
                |_world, _ctx, _buf| Ok(()),
            )
            .unwrap();
        builder
            .add_parallel_system(
                SystemDescriptor::new("game.observe_b").reads("engine.transform3d@1"),
                |_world, _ctx, _buf| Ok(()),
            )
            .unwrap();
        builder
            .add_checked_system(
                SystemDescriptor::new("game.mutate")
                    .reads("engine.transform3d@1")
                    .writes("engine.transform3d@1")
                    .after("game.observe_a")
                    .after("game.observe_b"),
                |_world, _ctx| Ok(()),
            )
            .unwrap();

        let mut engine = builder.build(scene, 1).unwrap();
        engine.step(InputState::default()).unwrap();

        let summary = summarize_engine_schedule(&engine).unwrap();
        assert_eq!(summary.total_systems, 3);
        assert_eq!(summary.waves_count, 2);
        assert_eq!(summary.parallel_waves_count, 1);
        assert_eq!(summary.max_wave_width, 2);
        assert_eq!(
            summary.waves[0].systems,
            vec!["game.observe_a", "game.observe_b"]
        );
        assert_eq!(summary.waves[1].systems, vec!["game.mutate"]);
        assert_eq!(summary.conflicts.len(), 2);
        assert!(
            summary
                .conflicts
                .iter()
                .all(|c| c.second == "game.mutate" && c.targets == vec!["engine.transform3d@1"])
        );
        let exec = summary
            .parallel_execution
            .expect("parallel execution stats");
        assert!(exec.waves_executed >= 1);
    }
}
