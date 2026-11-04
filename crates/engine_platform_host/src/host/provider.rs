//! The provider side of the driver: what a host implements to serve services.
use crate::port;
use engine_platform::wire::{CapabilityInfo, Service, UnsupportedReason};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The services a provider can serve now. A service the provider does not list is
/// unavailable with reason `platform`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub services: BTreeMap<Service, CapabilityInfo>,
}
impl Capabilities {
    /// No service available.
    pub fn none() -> Self {
        Self::default()
    }
    /// Every listed service available.
    pub fn available(services: &[Service]) -> Self {
        let mut caps = Self::default();
        for service in services {
            caps = caps.with(*service, true, None);
        }
        caps
    }
    pub fn with(
        mut self,
        service: Service,
        available: bool,
        reason: Option<UnsupportedReason>,
    ) -> Self {
        self.services
            .insert(service, CapabilityInfo { available, reason });
        self
    }
}

/// Exactly the contract's trait. Every call is non-blocking and runs on the engine
/// thread. The provider reports results and state through [`PlatformProvider::poll`].
pub trait PlatformProvider {
    /// The services this provider serves, read at every attach.
    fn capabilities(&self) -> Capabilities;
    /// A new session starts. Initial facts are then reported through `poll`.
    fn begin_session(&mut self, s: &port::BeginSession);
    /// A request with store and ad unit ids already mapped.
    fn dispatch(&mut self, r: &port::OutboundRequest);
    /// Desired state, idempotent.
    fn reconcile(&mut self, d: &port::Desired);
    /// A fire-and-forget effect.
    fn effect(&mut self, e: &port::Effect);
    /// A store, consent or config query the driver schedules.
    fn refresh(&mut self, r: &port::Refresh);
    /// Acknowledge or consume a store transaction; only from the commit barrier (J4).
    fn finish(&mut self, f: &port::Finish);
    /// Append every event that arrived since the last poll.
    fn poll(&mut self, sink: &mut Vec<port::ProviderEvent>);
}
