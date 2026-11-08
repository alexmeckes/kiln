//! Platform services (H3, H7.3, H7.6; MH-09). The stub has no provider: inbound port events are
//! validated, counted and dropped with one log line, and nothing is ever dispatched.
use super::ffi::{Callbacks, EH_BUSY, EH_LOG_INFO, EH_OK, EhEnvironment};
use crate::{Result, native::PlayerRuntime};
use engine_core::InputState;
use std::path::Path;

/// What `PlatformHost::new` needs from the configuration (B2).
#[derive(Clone, Debug)]
#[allow(dead_code)] // read by MH-09
pub(crate) struct HostInfo {
    pub platform: u32,
    pub device_class: u32,
    pub build: u64,
    pub app_version: String,
    pub os_version: String,
    pub device_model: String,
    pub locale: String,
    pub modules_json: String,
}
/// The durable view captured with a progress write (B5); `()` until MH-09.
#[allow(dead_code)]
pub(crate) type CommitBasis = ();

/// B4: the inbound queue holds at most 256 messages and 4 MiB.
const MAX_QUEUE_MESSAGES: usize = 256;

pub(crate) struct Services {
    dropped: u32,
}
impl Services {
    pub fn new(_data_dir: &Path, _info: &HostInfo) -> Result<Self> {
        Ok(Self { dropped: 0 })
    }
    /// The binding call (B2): sends `begin_session` to every module.
    pub fn attach(&mut self, _rt: &PlayerRuntime, _cb: &mut Callbacks) -> Result<()> {
        Ok(())
    }
    /// B1, B4: one inbound `engine.platform.port@1` message, already bounded to 64 KiB by the ABI.
    pub fn enqueue(&mut self, json: &[u8]) -> Result<u32> {
        let text = std::str::from_utf8(json).map_err(|_| "service event is not UTF-8")?;
        engine_model::parse_unique_json(text, 64 * 1024)?;
        if self.dropped as usize >= MAX_QUEUE_MESSAGES {
            return Ok(EH_BUSY);
        }
        self.dropped += 1;
        Ok(EH_OK)
    }
    /// H3: every frame, every state.
    pub fn pump(&mut self, _rt: &PlayerRuntime, _host_ms: u64, cb: &mut Callbacks) -> Result<()> {
        if std::mem::take(&mut self.dropped) > 0 {
            cb.log(
                EH_LOG_INFO,
                "port event(s) dropped: no platform provider is registered",
            );
        }
        Ok(())
    }
    pub fn before_step(
        &mut self,
        _rt: &PlayerRuntime,
        _input: &mut InputState,
        _host_ms: u64,
    ) -> Result<()> {
        Ok(())
    }
    pub fn after_step(
        &mut self,
        _rt: &PlayerRuntime,
        _host_ms: u64,
        _cb: &mut Callbacks,
    ) -> Result<()> {
        Ok(())
    }
    pub fn step_failed(&mut self) {}
    pub fn suspend(&mut self, _rt: &PlayerRuntime) -> Result<()> {
        Ok(())
    }
    pub fn resumed(&mut self) {}
    pub fn environment(&mut self, _env: &EhEnvironment) {}
    pub fn clock_changed(&mut self) {}
    /// L2: true while a provider overlay is open. Always false until MH-09 / MH-10.
    pub fn overlay_open(&self) -> bool {
        false
    }
    #[allow(dead_code)] // MH-09 / MH-07
    pub fn take_flush_request(&mut self) -> Option<u64> {
        None
    }
    #[allow(dead_code)] // MH-07
    pub fn commit_basis(&self, _rt: &PlayerRuntime) -> Result<CommitBasis> {
        Ok(())
    }
    #[allow(dead_code)] // MH-07
    pub fn committed(&mut self, _slot: u8, _basis: CommitBasis) -> Result<()> {
        Ok(())
    }
}
