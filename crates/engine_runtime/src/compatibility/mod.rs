//! Legacy arena input/snapshot facade and default-arena installation.
//!
//! This is the runtime's explicit game dependency exception, not a generic engine
//! primitive. Existing root exports and Simulation methods remain compatible.
//! New game rules belong in game crates; generic systems use Engine/InputState.
use super::Simulation;
use engine_core::{EngineBuilder, Plugin};
use engine_model::Scene;
pub use game_arena::{InputFrame, Snapshot};
use std::collections::BTreeMap;

pub(super) fn install_types(builder: &mut EngineBuilder) -> Result<(), String> {
    game_arena::ArenaTypesPlugin.build(builder)
}

pub(super) fn install_for_scene(builder: &mut EngineBuilder, scene: &Scene) -> Result<(), String> {
    if scene
        .entities
        .values()
        .any(|entity| entity.components.contains_key("game.player@1"))
    {
        game_arena::ArenaPlugin.build(builder)
    } else {
        install_types(builder)
    }
}

/// A bundled arena world needs the same gameplay contract in every member.
/// Mixed worlds must select an explicit application instead of changing the
/// catalog as they transition between scenes.
pub(super) fn install_for_scenes(
    builder: &mut EngineBuilder,
    scenes: &BTreeMap<String, Scene>,
) -> Result<(), String> {
    if scenes.values().any(|scene| {
        scene
            .entities
            .values()
            .any(|entity| entity.components.contains_key("game.player@1"))
    }) {
        let every_scene_has_one_player = scenes.values().all(|scene| {
            scene
                .entities
                .values()
                .filter(|entity| entity.components.contains_key("game.player@1"))
                .count()
                == 1
        });
        if !every_scene_has_one_player {
            return Err(
                "Mixed legacy-arena and generic scenes require a custom application \
                 factory; the bundled arena needs exactly one player in every scene"
                    .into(),
            );
        }
        game_arena::ArenaPlugin.build(builder)
    } else {
        install_types(builder)
    }
}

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
        game_arena::compatibility_snapshot(&self.engine)
    }
    pub fn snapshot(&self) -> Snapshot {
        self.try_snapshot()
            .expect("Registered state must remain serializable")
    }
}
