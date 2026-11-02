//! Legacy arena input/snapshot facade and default-arena installation.
//!
//! Arena behavior is installed only with `bundled-arena`; selection rules live
//! in game_arena. Default builds retain neutral wire adapters without game rules.
//! Existing root exports and Simulation methods remain compatible.
//! New game rules belong in game crates; generic systems use Engine/InputState.
use super::Simulation;
#[cfg(not(feature = "bundled-arena"))]
use engine_core::EngineBuilder;
pub use engine_legacy::{InputFrame, Snapshot};
#[cfg(not(feature = "bundled-arena"))]
use engine_model::Scene;
#[cfg(not(feature = "bundled-arena"))]
use std::collections::BTreeMap;

#[cfg(feature = "bundled-arena")]
pub(super) use game_arena::composition::{install_for_scene, install_for_scenes, install_types};

impl Simulation {
    pub fn step(&mut self, input: InputFrame) -> Result<(), String> {
        self.engine.step(self.compatibility_input(input)?)
    }
    /// Legacy input mapping followed by the same profiled logical-action step.
    pub fn step_profiled(
        &mut self,
        input: InputFrame,
        now_ms: &mut dyn FnMut() -> f64,
    ) -> (Result<(), String>, engine_core::TickProfile) {
        let mut clock = engine_core::profiling::ProfileClock::new(now_ms);
        let start = clock.now_ms();
        let mapped = self.compatibility_input(input);
        let mapping_ms = clock.elapsed_ms(start);
        let (result, mut report) = match mapped {
            Ok(input) => self.engine.step_profiled(input, &mut || clock.now_ms()),
            Err(error) => (
                Err(error.clone()),
                engine_core::TickProfile {
                    tick_before: self.engine.tick(),
                    tick_after: self.engine.tick(),
                    fault: Some(error),
                    failed_phase: Some("compatibility_input".into()),
                    clock_valid: true,
                    ..Default::default()
                },
            ),
        };
        report.phases.insert(
            0,
            engine_core::ProfileSample {
                name: "compatibility_input".into(),
                duration_ms: mapping_ms,
            },
        );
        report.total_ms = clock.elapsed_ms(start);
        report.clock_valid &= clock.is_valid();
        (result, report)
    }
    pub fn advance(&mut self, ticks: u32, input: InputFrame) -> Result<(), String> {
        self.engine.advance(ticks, self.compatibility_input(input)?)
    }
    fn compatibility_input(&self, input: InputFrame) -> Result<engine_core::InputState, String> {
        let mut mapped = input.into_input_state()?;
        mapped
            .actions
            .retain(|name, value| *value != 0. || self.engine.world().has_action(name));
        Ok(mapped)
    }
    pub fn try_snapshot(&self) -> Result<Snapshot, String> {
        #[cfg(feature = "bundled-arena")]
        {
            game_arena::compatibility_snapshot(&self.engine)
        }
        #[cfg(not(feature = "bundled-arena"))]
        {
            engine_legacy::snapshot(&self.engine)
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        self.try_snapshot()
            .expect("Registered state must remain serializable")
    }
}

#[cfg(not(feature = "bundled-arena"))]
pub(super) fn install_types(_: &mut EngineBuilder) -> Result<(), String> {
    Ok(())
}
#[cfg(not(feature = "bundled-arena"))]
pub(super) fn install_for_scene(_: &mut EngineBuilder, _: &Scene) -> Result<(), String> {
    Ok(())
}
#[cfg(not(feature = "bundled-arena"))]
pub(super) fn install_for_scenes(
    _: &mut EngineBuilder,
    _: &BTreeMap<String, Scene>,
) -> Result<(), String> {
    Ok(())
}
