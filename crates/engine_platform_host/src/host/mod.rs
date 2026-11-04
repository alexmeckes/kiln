//! The shared host driver.
//!
//! INTERFACE COMMIT: public signatures are final; bodies are partial.
pub mod budget;
pub mod journal;
pub mod provider;
pub mod timing;

use crate::bindings::{Bindings, Channel, Profile};
use engine_core::{EngineWorld, InputState};
use engine_platform::durable::DurableView;
use engine_platform::wire::{
    ClockSample, DeviceClass, HostEnvironment, Platform, PreviousExit, Service,
};
use provider::PlatformProvider;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

pub use journal::peek_live_ops;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostMode {
    /// A real provider; the driver dispatches.
    Live,
    /// Replaying a tape: the driver polls nothing, appends nothing and never dispatches (I7).
    Replay,
    /// The mock provider around a scenario run; `host_ms` is derived from the tick.
    Mock,
}

#[derive(Clone, Debug)]
pub struct AppInfo {
    pub app_version: String,
    pub build: u64,
    pub os: String,
    pub device_class: DeviceClass,
    pub locale: String,
    pub test_mode: bool,
}

#[derive(Clone, Debug)]
pub struct HostConfig {
    pub mode: HostMode,
    pub platform: Platform,
    pub channel: Channel,
    pub profile: Profile,
    /// Platform messages per step, at most 8.
    pub budget_messages: u8,
    pub bindings: Bindings,
    pub app: AppInfo,
    /// A fresh instance is `uuid::Builder::from_random_bytes(entropy)`; the driver has no
    /// source of randomness of its own.
    pub entropy: [u8; 16],
}

#[derive(Clone, Debug)]
pub struct LaunchInfo {
    pub cold: bool,
    pub from_notification: Option<String>,
    pub previous_exit: PreviousExit,
    pub adopted_cloud: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    Active,
    Inactive,
    Obscured,
    Background,
}

/// A fact from the host core (clock, lifecycle, environment); never from an SDK module.
#[derive(Clone, Debug)]
pub enum HostFact {
    Clock(ClockSample),
    Resumed { from_notification: Option<String> },
    Environment(HostEnvironment),
    Lifecycle(Lifecycle),
}

/// A journal image to write atomically, then confirm with `journal_persisted(version)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalWrite {
    pub version: u64,
    pub bytes: Vec<u8>,
}

/// The engine live-ops values (J12).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LiveOps {
    pub min_build: Option<u64>,
    pub recommended_build: Option<u64>,
    pub disabled: BTreeSet<Service>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedRequest {
    pub id: u64,
    pub kind: String,
    pub placement: Option<String>,
    pub unit_id: Option<String>,
    pub test_unit: bool,
    pub host_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    Config(String),
    Slot(u8),
    NotAttached,
    Lane(String),
}
impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::Config(why) => write!(f, "invalid host configuration: {why}"),
            HostError::Slot(slot) => write!(f, "progress slot {slot} is out of range 0..=3"),
            HostError::NotAttached => write!(f, "the host has no attached session"),
            HostError::Lane(why) => write!(f, "input lane: {why}"),
        }
    }
}
impl std::error::Error for HostError {}

pub struct PlatformHost {
    cfg: HostConfig,
    provider: Box<dyn PlatformProvider>,
    live_ops: LiveOps,
    instance: Uuid,
    log: Vec<LoggedRequest>,
}

impl PlatformHost {
    pub fn new(
        cfg: HostConfig,
        journal: Option<Vec<u8>>,
        provider: Box<dyn PlatformProvider>,
    ) -> Result<Self, HostError> {
        let live_ops = peek_live_ops(journal.as_deref());
        let instance = uuid::Builder::from_random_bytes(cfg.entropy).into_uuid();
        Ok(Self {
            cfg,
            provider,
            live_ops,
            instance,
            log: Vec::new(),
        })
    }
    pub fn live_ops(&self) -> &LiveOps {
        &self.live_ops
    }
    pub fn instance(&self) -> Uuid {
        self.instance
    }
    pub fn attach(&mut self, _w: &EngineWorld, _launch: LaunchInfo) -> Result<(), HostError> {
        let _ = &self.provider;
        Ok(())
    }
    pub fn host_fact(&mut self, _f: HostFact) {}
    pub fn before_step(
        &mut self,
        _w: &EngineWorld,
        _input: &mut InputState,
        _host_ms: u64,
    ) -> Result<(), HostError> {
        let _ = self.cfg.budget_messages;
        Ok(())
    }
    pub fn after_step(&mut self, _w: &EngineWorld, _host_ms: u64) -> Result<(), HostError> {
        Ok(())
    }
    /// Poll the provider and journal with no step; appends nothing to any input (EI-054).
    pub fn pump(&mut self, _w: &EngineWorld, _host_ms: u64) -> Result<(), HostError> {
        Ok(())
    }
    /// The host reports that the step it just ran returned `Err` (J8, J10).
    pub fn step_failed(&mut self) {}
    /// Whether the world is paused and a neutral step should carry queued messages.
    pub fn neutral_step_due(&self, _host_ms: u64) -> bool {
        false
    }
    pub fn suspend(&mut self, _w: &EngineWorld) -> Result<(), HostError> {
        Ok(())
    }
    pub fn committed(&mut self, _slot: u8, _v: &DurableView) -> Result<(), HostError> {
        Ok(())
    }
    pub fn slot_retired(&mut self, _slot: u8) {}
    pub fn take_journal_write(&mut self) -> Option<JournalWrite> {
        None
    }
    pub fn journal_persisted(&mut self, _version: u64) {}
    pub fn request_log(&self) -> &[LoggedRequest] {
        &self.log
    }
}
