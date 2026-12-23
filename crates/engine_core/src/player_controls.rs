//! Opt-in pause authority shared by headless inputs and browser controls.
use crate::{Engine, EngineBuilder, EngineWorld, InputState};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone)]
struct Controls {
    action: String,
    read: fn(&EngineWorld) -> bool,
    write: fn(&mut EngineWorld, bool) -> Result<(), String>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PauseLatch {
    held: bool,
}

/// Default pause state. Applications with an existing pause resource can instead
/// register adapters to that resource; there must be only one pause authority.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayerPause {
    pub paused: bool,
}

#[derive(Clone, Serialize)]
pub struct PlayerControlsState {
    pub pause_action: String,
    pub paused: bool,
}

impl EngineBuilder {
    /// Register the default pause action/resource. The kernel freezes the entire
    /// schedule and simulation clock while paused, but still admits pause input.
    pub fn enable_player_controls(&mut self, action: &str) -> Result<&mut Self, String> {
        self.register_action(action, "Pause or resume the complete runtime", 0., 1.)?;
        self.register_resource("engine.player_pause@1", PlayerPause::default(), |_| Ok(()))?;
        self.register_player_controls(
            action,
            |world| world.resource::<PlayerPause>().unwrap().paused,
            |world, paused| {
                world.resource_mut::<PlayerPause>().unwrap().paused = paused;
                Ok(())
            },
        )
    }

    /// Adapt an existing game-owned pause flag and optional pause presentation.
    /// The action is consumed by the kernel; game systems must not toggle it too.
    /// Callbacks are trusted, versioned application code and must have no external
    /// side effects. The writer runs on an independent validated candidate at zero
    /// delta time, so it must not edit solver state or advance gameplay.
    pub fn register_player_controls(
        &mut self,
        action: &str,
        read: fn(&EngineWorld) -> bool,
        write: fn(&mut EngineWorld, bool) -> Result<(), String>,
    ) -> Result<&mut Self, String> {
        let descriptor = self
            .registry
            .actions
            .get(action)
            .ok_or("Register the pause action first")?;
        if descriptor.minimum != 0. || descriptor.maximum != 1. || descriptor.default != 0. {
            return Err("Pause action must have range [0,1] and default 0".into());
        }
        if self.extension::<Controls>().is_some() {
            return Err("Player controls already registered".into());
        }
        self.register_resource(
            "engine.player_control_latch@1",
            PauseLatch::default(),
            |_| Ok(()),
        )?;
        self.register_extension(
            "engine.player_controls@1",
            json!({"version":1,"pause_action":action,"pause_freezes":"schedule_and_clock"}),
            Controls {
                action: action.into(),
                read,
                write,
            },
        )
    }
}
impl Engine {
    pub fn player_controls(&self) -> Option<PlayerControlsState> {
        let controls = self.world().extension::<Controls>()?;
        Some(PlayerControlsState {
            pause_action: controls.action.clone(),
            paused: (controls.read)(self.world()),
        })
    }

    /// A rejected callback leaves the current runtime intact. No startup or tick
    /// is executed. The saved input latch is preserved across host commands.
    pub fn player_paused_candidate(&self, paused: bool) -> Result<Self, String> {
        let controls = self
            .world()
            .extension::<Controls>()
            .ok_or("Player controls are not registered")?
            .clone();
        let candidate = self.edited_candidate(|world| (controls.write)(world, paused))?;
        if (controls.read)(candidate.world()) != paused {
            return Err("Pause adapter did not apply the requested state".into());
        }
        Ok(candidate)
    }
    pub fn set_player_paused(&mut self, paused: bool) -> Result<(), String> {
        if self
            .player_controls()
            .ok_or("Player controls are not registered")?
            .paused
            != paused
        {
            *self = self.player_paused_candidate(paused)?;
        }
        Ok(())
    }
    #[inline]
    pub(crate) fn pause_action_name(&self) -> Option<&str> {
        self.world()
            .extension::<Controls>()
            .map(|controls| controls.action.as_str())
    }
    pub(crate) fn admit_player_input(&mut self, input: &mut InputState) -> Result<bool, String> {
        let Some((pressed, paused, read)) = self.world.extension::<Controls>().map(|controls| {
            let pressed = input.action(&controls.action) > 0.;
            let paused = (controls.read)(&self.world);
            (pressed, paused, controls.read)
        }) else {
            return Ok(true);
        };
        let was_held = self.world.resource::<PauseLatch>().unwrap().held;
        if pressed && !was_held {
            self.set_player_paused(!paused)?;
        }
        if was_held != pressed {
            self.world.resource_mut::<PauseLatch>().unwrap().held = pressed;
        }
        if !input.actions.is_empty()
            && let Some(controls) = self.world.extension::<Controls>()
            && input.actions.contains_key(&controls.action)
        {
            let action = controls.action.clone();
            input.actions.remove(&action);
        }
        Ok(!read(&self.world))
    }
}
