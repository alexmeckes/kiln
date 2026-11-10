//! Saves (H4, H7.7, H16; MH-07). The stub is today's behavior: the exact quick slot is restored at
//! prepare and written synchronously on every exit from ACTIVE. An unreadable slot is an error
//! (EI-004 is MH-07's), never overwritten.
use super::services::Services;
use crate::{Result, SaveStore, VerifiedPackage, native::PlayerRuntime};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) struct Restored {
    pub runtime: PlayerRuntime,
    pub loaded: bool,
    pub restored_checkpoint_hash: Option<String>,
    /// `Some(reason)` starts the handle in RECOVERY (restore matrix step 3).
    pub recovery: Option<String>,
}

pub(crate) struct Saves {
    store: SaveStore,
    app_id: String,
    loaded: bool,
}
impl Saves {
    pub fn open(data_dir: &Path, package: &VerifiedPackage) -> Result<Self> {
        Ok(Self {
            store: SaveStore::open(&data_dir.join("saves"), &package.config.app_id)?,
            app_id: package.config.app_id.clone(),
            loaded: false,
        })
    }
    pub fn restore(&mut self, fresh: PlayerRuntime) -> Result<Restored> {
        let saved = fresh.restore_slot(&self.store, &self.app_id)?;
        self.loaded = saved.is_some();
        let runtime = saved.unwrap_or(fresh);
        let restored_checkpoint_hash = self
            .loaded
            .then(|| engine_core::canonical_hash(&runtime.engine().checkpoint()?))
            .transpose()?;
        Ok(Restored {
            runtime,
            loaded: self.loaded,
            restored_checkpoint_hash,
            recovery: None,
        })
    }
    /// L4: the exact (and, from MH-07, progress) write on leaving ACTIVE. F7: the world is
    /// fully validated first, so a save is never written from, and never silently skipped
    /// over, a world complete validation rejects (the failure faults the session).
    pub fn on_exit_active(
        &mut self,
        rt: &mut PlayerRuntime,
        _services: &mut Services,
    ) -> Result<()> {
        rt.validate_full()?;
        rt.write_slot(&self.store, &self.app_id)
    }
    pub fn poll(&mut self, _services: &mut Services) -> Result<()> {
        Ok(())
    }
    pub fn after_tick(&mut self, _rt: &PlayerRuntime, _services: &mut Services) -> Result<()> {
        Ok(())
    }
    pub fn autosave_due(
        &mut self,
        _active_ms: u64,
        _rt: &PlayerRuntime,
        _services: &mut Services,
    ) -> Result<()> {
        Ok(())
    }
    pub fn in_flight(&self) -> bool {
        false
    }
    pub fn recover(&mut self, _action: u32, _dir: Option<&Path>) -> Result<Option<PlayerRuntime>> {
        Err("recovery_unsupported".into())
    }
    pub fn report(&self) -> Value {
        json!({"path": if self.loaded { "exact" } else { "fresh" }})
    }
}
