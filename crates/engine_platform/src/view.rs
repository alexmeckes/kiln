//! The read-only state view the host driver (PS-4a) uses. The driver reads only through
//! this type.
use crate::manifest::PlatformManifest;
use crate::state::{Desired, EffectEntry, HostSession, PlatformState, RequestRecord};
use crate::wire::TxState;
use engine_core::EngineWorld;
use uuid::Uuid;

pub struct PlatformView<'a> {
    state: &'a PlatformState,
    manifest: &'a PlatformManifest,
}

/// The view of a world's platform state; `None` without the plugin.
pub fn view(world: &EngineWorld) -> Option<PlatformView<'_>> {
    Some(PlatformView {
        state: world.resource::<PlatformState>()?,
        manifest: world.extension::<PlatformManifest>()?,
    })
}

impl<'a> PlatformView<'a> {
    /// Platform boundaries admitted so far (every step call). A non-granting message
    /// counts as delivered once this has advanced past the step that carried it (J10).
    pub fn boundary(&self) -> u64 {
        self.state.boundary
    }
    pub fn session(&self) -> Option<&'a HostSession> {
        self.state.session.as_ref()
    }
    pub fn ready(&self) -> bool {
        self.state.ready
    }
    /// Every record, pending or finished, by id.
    pub fn requests(&self) -> impl Iterator<Item = &'a RequestRecord> + use<'a> {
        self.state.requests.records.values()
    }
    /// Effects after `cursor`, and whether the cursor fell behind the retained window.
    pub fn effects_after(&self, cursor: u64) -> (bool, &'a [EffectEntry]) {
        (
            self.state.effects.cursor_lost(cursor),
            self.state.effects.after(cursor),
        )
    }
    pub fn effect_serial(&self) -> u64 {
        self.state.effects.serial
    }
    /// Desired state with its revision.
    pub fn desired(&self) -> &'a Desired {
        &self.state.desired
    }
    /// The world's high-water seq for an install instance, if it holds a mark.
    pub fn mark(&self, instance: &Uuid) -> Option<u64> {
        self.state
            .ledger
            .hwm
            .get(&instance.to_string())
            .map(|mark| mark.seq)
    }
    /// Free inbox slots.
    pub fn inbox_free(&self) -> usize {
        crate::state::MAX_INBOX - self.state.inbox.items.len()
    }
    /// The ledger state of a simulation transaction id.
    pub fn transaction_state(&self, id: &str) -> Option<TxState> {
        self.state
            .ledger
            .transactions
            .get(id)
            .map(|record| record.state)
    }
    pub fn admission_serial(&self) -> u64 {
        self.state.ledger.admission_serial
    }
    pub fn manifest(&self) -> &'a PlatformManifest {
        self.manifest
    }
}
