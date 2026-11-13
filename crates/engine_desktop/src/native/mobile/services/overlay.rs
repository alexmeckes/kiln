//! L2: the provider overlay. A show opens it on `ads.presented{id}`, or when the host leaves for
//! INACTIVE or BACKGROUND while an `ads.show` is dispatched and unresolved; the earliest of
//! `ads.dismissed`, `ads.surface_cleared`, `ads.show_failed` and `result` for it closes it, and
//! every attach clears it.
use super::Effective;
use engine_core::EngineWorld;
use engine_platform::state::{RequestId, RequestState};
use engine_platform_host::port::ProviderEvent;
use std::collections::BTreeSet;

#[derive(Debug, Default)]
pub(super) struct Overlay {
    /// `ads.show` requests dispatched and not yet resolved.
    shows: BTreeSet<u64>,
    open: Option<u64>,
}

impl Overlay {
    pub fn dispatched(&mut self, id: u64) {
        self.shows.insert(id);
    }
    pub fn lifecycle(&mut self, to: Effective) {
        if matches!(to, Effective::Inactive | Effective::Background) && self.open.is_none() {
            self.open = self.shows.last().copied();
        }
    }
    pub fn event(&mut self, event: &ProviderEvent) {
        match event {
            ProviderEvent::AdsPresented(show) => {
                if self.shows.contains(&show.id) {
                    self.open = Some(show.id);
                }
            }
            ProviderEvent::AdsDismissed(show) | ProviderEvent::AdsSurfaceCleared(show) => {
                self.close(show.id)
            }
            ProviderEvent::AdsShowFailed(failed) => self.close(failed.id),
            ProviderEvent::Result(result) => self.close(result.id),
            _ => {}
        }
    }
    fn close(&mut self, id: u64) {
        self.shows.remove(&id);
        if self.open == Some(id) {
            self.open = None;
        }
    }
    /// EI-821: the driver resolves a show without a provider event (the 120 s watchdog), so
    /// shows whose request is no longer pending in the world are dropped.
    pub fn prune(&mut self, world: &EngineWorld) {
        let pending = |id: u64| {
            engine_platform::api::request_state(world, RequestId(id))
                .is_some_and(|record| matches!(record.state, RequestState::Pending))
        };
        self.shows.retain(|id| pending(*id));
        if self.open.is_some_and(|id| !pending(id)) {
            self.open = None;
        }
    }
    pub fn attach(&mut self) {
        *self = Self::default();
    }
    pub fn open(&self) -> bool {
        self.open.is_some()
    }
}
