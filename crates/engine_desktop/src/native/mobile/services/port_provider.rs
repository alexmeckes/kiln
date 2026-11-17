//! B1, B3, B4, B8: the provider MobileCore's driver talks to. Outbound calls become
//! `engine.platform.port@1` messages for one service each, queued for `service_request`; inbound
//! messages from `engine_host_service_event` wait in a bounded queue until the driver polls.
//! Both live in one [`Bridge`] that `Services` shares with the provider.
use super::{overlay::Overlay, route};
use engine_platform::wire::{FailReason, Outcome, RequestKind, Service};
use engine_platform_host::port::{self, ProviderEvent, ResultEvent};
use engine_platform_host::{Capabilities, PlatformProvider};
use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

/// B4: the inbound queue holds at most 256 messages and 4 MiB.
pub(super) const MAX_QUEUE_MESSAGES: usize = 256;
pub(super) const MAX_QUEUE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Counts {
    pub accepted: u64,
    pub rejected: u64,
    pub busy: u64,
    pub discarded: u64,
    pub sent: u64,
    pub unrouted: u64,
    pub failed: u64,
    pub flush_requested: u64,
    pub flush_committed: u64,
    pub flush_failed: u64,
}

/// The state `Services` and its `PortProvider` share.
#[derive(Debug, Default)]
pub(super) struct Bridge {
    /// The services a registered module serves (B8, R4); never `cloud` or `network_time`.
    pub served: BTreeSet<Service>,
    /// Outbound messages for `service_request`, in order.
    pub outbox: VecDeque<(Service, Vec<u8>)>,
    /// Inbound messages, in enqueue order.
    pub inbox: VecDeque<Vec<u8>>,
    pub inbox_bytes: usize,
    /// Lines for the shell's log at `Services`' next call that has the callbacks.
    pub notes: Vec<String>,
    /// MobileCore's own results (`persistence.flush`), delivered at the next poll.
    pub events: Vec<ProviderEvent>,
    /// The id of a dispatched `persistence.flush` the saves have not taken yet.
    pub flush: Option<u64>,
    pub overlay: Overlay,
    /// The modules' `capabilities` reports merged per service, latest entry wins (B8): the
    /// driver keeps only the last event, so every forwarded report carries the whole map.
    pub reported: Capabilities,
    pub counts: Counts,
}

pub(super) type Shared = Arc<Mutex<Bridge>>;

pub(super) fn lock(shared: &Shared) -> MutexGuard<'_, Bridge> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

impl Bridge {
    /// Queue one outbound message; a message for a service no module serves is dropped (B8).
    fn push(&mut self, service: Service, bytes: Vec<u8>) {
        if self.served.contains(&service) {
            self.outbox.push_back((service, bytes));
        } else {
            self.counts.unrouted += 1;
        }
    }
    /// B4: false when the queue is full (256 messages or 4 MiB).
    pub fn enqueue(&mut self, bytes: &[u8]) -> bool {
        if self.inbox.len() >= MAX_QUEUE_MESSAGES
            || self.inbox_bytes + bytes.len() > MAX_QUEUE_BYTES
        {
            self.counts.busy += 1;
            return false;
        }
        self.inbox_bytes += bytes.len();
        self.inbox.push_back(bytes.to_vec());
        true
    }
    /// No session polls: the queue is emptied so it never sticks at `EH_BUSY`.
    pub fn discard_inbox(&mut self) {
        self.counts.discarded += self.inbox.len() as u64;
        self.inbox.clear();
        self.inbox_bytes = 0;
    }
    /// B3 last row: the saves settled a `persistence.flush`.
    pub fn flush_settled(&mut self, id: u64, tick: Result<u64, ()>) {
        let outcome = match tick {
            Ok(tick) => {
                self.counts.flush_committed += 1;
                Outcome::Committed {
                    tick: Some(tick),
                    remote_revision: None,
                }
            }
            Err(()) => {
                self.counts.flush_failed += 1;
                Outcome::Failed {
                    reason: FailReason::Io,
                }
            }
        };
        self.events
            .push(ProviderEvent::Result(ResultEvent { id, outcome }));
    }
    /// Fold one report into the merged map and rewrite it to the merged map.
    fn merge(&mut self, capabilities: &mut Capabilities) {
        self.reported
            .services
            .extend(std::mem::take(&mut capabilities.services));
        capabilities.services = self.reported.services.clone();
    }
    /// B6 ruling: a module's `capabilities` report only speaks for the services it serves,
    /// and never makes `cloud` or `network_time` available.
    fn clamp(&mut self, capabilities: &mut Capabilities) {
        let served = &self.served;
        let dropped: Vec<Service> = capabilities
            .services
            .keys()
            .filter(|service| !served.contains(service))
            .copied()
            .collect();
        for service in dropped {
            capabilities.services.remove(&service);
            self.notes.push(format!(
                "port capabilities: {} ignored (not served by a module)",
                service_name(service)
            ));
        }
    }
}

/// The wire name of a service (`remote_config`, `open_url`, ...).
pub(super) fn service_name(service: Service) -> String {
    match serde_json::to_value(service) {
        Ok(serde_json::Value::String(name)) => name,
        _ => format!("{service:?}"),
    }
}

/// The provider of a mobile shell's modules (B1).
pub(super) struct PortProvider(pub Shared);

impl PlatformProvider for PortProvider {
    fn capabilities(&self) -> Capabilities {
        let bridge = lock(&self.0);
        Capabilities::available(&bridge.served.iter().copied().collect::<Vec<_>>())
    }
    fn begin_session(&mut self, session: &port::BeginSession) {
        let mut bridge = lock(&self.0);
        let split = route::begin_session(session, &bridge.served);
        for (service, message) in split {
            bridge.push(service, port::encode(&message));
        }
    }
    fn dispatch(&mut self, request: &port::OutboundRequest) {
        let mut bridge = lock(&self.0);
        let kind = RequestKind::from_name(&request.kind);
        if kind == Some(RequestKind::PersistenceFlush) {
            bridge.counts.flush_requested += 1;
            bridge.flush = Some(request.id);
            return;
        }
        match kind.and_then(route::request) {
            Some(service) => {
                if kind == Some(RequestKind::AdsShow) && bridge.served.contains(&service) {
                    bridge.overlay.dispatched(request.id);
                }
                bridge.push(service, port::encode(request));
            }
            None => bridge.counts.unrouted += 1,
        }
    }
    fn reconcile(&mut self, desired: &port::Desired) {
        let mut bridge = lock(&self.0);
        for (service, part) in route::reconcile(desired) {
            bridge.push(service, port::encode(&part));
        }
    }
    fn effect(&mut self, effect: &port::Effect) {
        lock(&self.0).push(route::effect(&effect.effect), port::encode(effect));
    }
    fn refresh(&mut self, refresh: &port::Refresh) {
        lock(&self.0).push(route::refresh(refresh.what), port::encode(refresh));
    }
    fn finish(&mut self, finish: &port::Finish) {
        lock(&self.0).push(route::FINISH, port::encode(finish));
    }
    /// B4: the inbox in order through `port::validate`; a rejected event is dropped and noted.
    fn poll(&mut self, sink: &mut Vec<ProviderEvent>) {
        let mut bridge = lock(&self.0);
        while let Some(bytes) = bridge.inbox.pop_front() {
            bridge.inbox_bytes -= bytes.len();
            match port::validate(&bytes) {
                Ok(mut event) => {
                    if let ProviderEvent::Capabilities(capabilities) = &mut event {
                        bridge.clamp(capabilities);
                        bridge.merge(capabilities);
                    }
                    bridge.overlay.event(&event);
                    bridge.counts.accepted += 1;
                    sink.push(event);
                }
                Err(error) => {
                    bridge.counts.rejected += 1;
                    bridge.notes.push(format!("port event rejected: {error}"));
                }
            }
        }
        let own = std::mem::take(&mut bridge.events);
        for event in &own {
            bridge.overlay.event(event);
        }
        sink.extend(own);
    }
}
