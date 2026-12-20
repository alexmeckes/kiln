//! Explicit legacy wire adapters. Arena schemas require the `arena-schema` feature.
//! This crate registers nothing implicitly and contains no game simulation.
#![forbid(unsafe_code)]
use engine_core::InputState;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(feature = "arena-schema")]
mod arena;
#[cfg(feature = "arena-schema")]
mod physics_authoring;
#[cfg(feature = "arena-schema")]
pub use arena::*;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct InputFrame {
    pub move_x: f32,
    pub move_z: f32,
    pub dash: bool,
}

impl InputFrame {
    pub fn validate(self) -> Result<(), String> {
        if !self.move_x.is_finite()
            || !self.move_z.is_finite()
            || self.move_x.abs() > 1.0
            || self.move_z.abs() > 1.0
        {
            return Err("input axes must be finite numbers between -1 and 1".into());
        }
        Ok(())
    }
}

pub use engine_core::{GameEvent, RenderEntity};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub tick: u64,
    pub seed: u64,
    pub score: u32,
    pub player_health: u32,
    pub dash_ready_tick: u64,
    pub dash_until_tick: u64,
    pub player_id: String,
    pub status: String,
    pub scene_revision: String,
    pub state_hash: String,
    pub entities: Vec<RenderEntity>,
    pub events: Vec<GameEvent>,
}

impl InputFrame {
    pub fn into_input_state(self) -> Result<InputState, String> {
        self.validate()?;
        Ok(InputState {
            actions: BTreeMap::from([
                ("move_x".into(), self.move_x),
                ("move_z".into(), self.move_z),
                ("dash".into(), if self.dash { 1. } else { 0. }),
            ]),
            messages: Vec::new(),
        })
    }
}

/// Legacy single-scene view for applications without the bundled arena.
pub fn snapshot(engine: &engine_core::Engine) -> Result<Snapshot, String> {
    let snapshot = engine.snapshot()?;
    Ok(Snapshot {
        tick: snapshot.tick,
        seed: snapshot.seed,
        score: 0,
        player_health: 0,
        dash_ready_tick: 0,
        dash_until_tick: 0,
        player_id: String::new(),
        status: if snapshot.fault.is_some() {
            "faulted"
        } else {
            "running"
        }
        .into(),
        scene_revision: snapshot.scene_revision,
        state_hash: snapshot.state_hash,
        entities: snapshot.entities,
        events: snapshot.events,
    })
}

#[cfg(not(feature = "arena-schema"))]
pub fn sample_scene() -> engine_model::Scene {
    engine_model::Scene {
        schema_version: 1,
        id: "00000000-0000-4000-8000-000000000001".into(),
        label: "Scene".into(),
        entities: BTreeMap::new(),
    }
}
