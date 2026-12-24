//! Self-hostable NAT-friendly HTTP relay server (`CollabRelayServer`),
//! room state management, and worker thread pool.

use super::PendingRelayRequest;
use super::ROOM_IDLE_TTL_SECS;
use super::encoding::RelayHostToken;
use super::handlers::dispatch_relay_request;
use super::http::{DecodedRelayResponse, relay_error_response};
use crate::CliError;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tiny_http::Server;

const RELAY_WORKER_THREAD_COUNT: usize = 32;

pub(super) enum PeerWaitSlot {
    Pending,
    Ready(DecodedRelayResponse),
    Unavailable(String),
}

pub(super) struct RoomState {
    pub(super) host_token: RelayHostToken,
    pub(super) last_activity: Instant,
    pub(super) queue: VecDeque<PendingRelayRequest>,
    pub(super) waiters: HashMap<String, Arc<(Mutex<PeerWaitSlot>, Condvar)>>,
}

impl RoomState {
    pub(super) fn new(host_token: RelayHostToken) -> Self {
        Self {
            host_token,
            last_activity: Instant::now(),
            queue: VecDeque::new(),
            waiters: HashMap::new(),
        }
    }

    pub(super) fn wake_all_peers_unavailable(&mut self, reason: &str) {
        for (_, waiter) in self.waiters.drain() {
            let (lock, cv) = &*waiter;
            let mut slot = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if matches!(*slot, PeerWaitSlot::Pending) {
                *slot = PeerWaitSlot::Unavailable(reason.to_owned());
                cv.notify_all();
            }
        }
        self.queue.clear();
    }
}

pub(super) struct RelayState {
    pub(super) rooms: HashMap<String, RoomState>,
    pub(super) shutting_down: bool,
}

impl RelayState {
    fn new() -> Self {
        Self {
            rooms: HashMap::new(),
            shutting_down: false,
        }
    }

    pub(super) fn reap_idle_rooms(&mut self, now: Instant) {
        let ttl = Duration::from_secs(ROOM_IDLE_TTL_SECS);
        let expired: Vec<String> = self
            .rooms
            .iter()
            .filter(|(_, room)| now.saturating_duration_since(room.last_activity) >= ttl)
            .map(|(code, _)| code.clone())
            .collect();
        for code in expired {
            if let Some(mut room) = self.rooms.remove(&code) {
                room.wake_all_peers_unavailable("Relay room expired due to inactivity");
            }
        }
    }
}

/// Self-hostable NAT-friendly HTTP relay server backed by `tiny_http::Server`,
/// a worker thread pool, and `Arc<(Mutex<RelayState>, Condvar)>`.
pub struct CollabRelayServer {
    addr: SocketAddr,
    http: Arc<Server>,
    shared: Arc<(Mutex<RelayState>, Condvar)>,
    stop: Arc<AtomicBool>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl CollabRelayServer {
    pub fn start(bind: SocketAddr) -> Result<Self, CliError> {
        let http = Arc::new(Server::http(bind).map_err(|error| {
            CliError::new(
                "relay_bind",
                error.to_string(),
                json!({ "bind": bind.to_string() }),
            )
        })?);
        let addr = http.server_addr().to_ip().ok_or_else(|| {
            CliError::new(
                "relay_bind",
                "Relay server did not expose an IP socket address",
                json!({}),
            )
        })?;
        let shared = Arc::new((Mutex::new(RelayState::new()), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let mut workers = Vec::with_capacity(RELAY_WORKER_THREAD_COUNT);
        for index in 0..RELAY_WORKER_THREAD_COUNT {
            let worker_http = Arc::clone(&http);
            let worker_shared = Arc::clone(&shared);
            let worker_stop = Arc::clone(&stop);
            let handle = thread::Builder::new()
                .name(format!("kiln-collab-relay-{index}"))
                .spawn(move || relay_worker_loop(worker_http, worker_shared, worker_stop))
                .map_err(|error| {
                    CliError::new("relay_spawn", error.to_string(), json!({ "worker": index }))
                })?;
            workers.push(handle);
        }

        Ok(Self {
            addr,
            http,
            shared,
            stop,
            workers: Mutex::new(workers),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn url(&self) -> String {
        match self.addr {
            SocketAddr::V4(v4) => format!("http://{}:{}", v4.ip(), v4.port()),
            SocketAddr::V6(v6) => format!("http://[{}]:{}", v6.ip(), v6.port()),
        }
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        {
            let (lock, cv) = &*self.shared;
            let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.shutting_down = true;
            for (_, mut room) in state.rooms.drain() {
                room.wake_all_peers_unavailable("Collab relay is shutting down");
            }
            cv.notify_all();
        }
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self
                .workers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.drain(..).collect()
        };
        for _ in 0..handles.len().max(RELAY_WORKER_THREAD_COUNT) {
            self.http.unblock();
        }
        for handle in handles {
            let _ = handle.join();
        }
    }
}

impl Drop for CollabRelayServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn relay_worker_loop(
    http: Arc<Server>,
    shared: Arc<(Mutex<RelayState>, Condvar)>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Acquire) {
        match http.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(mut request)) => {
                if stop.load(Ordering::Acquire) {
                    let _ = request.respond(relay_error_response(
                        503,
                        "relay_shutting_down",
                        "Collab relay is shutting down",
                    ));
                    break;
                }
                let response = dispatch_relay_request(&shared, &mut request);
                let _ = request.respond(response);
            }
            Ok(None) => {}
            Err(_) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
            }
        }
    }
}
