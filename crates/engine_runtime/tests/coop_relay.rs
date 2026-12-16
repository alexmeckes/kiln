#![cfg(not(target_arch = "wasm32"))]

#[allow(dead_code)]
#[path = "../examples/support/network_fixture.rs"]
mod fixture;

use engine_core::{Checkpoint, Transform};
use engine_runtime::network::relay::{CoopRelayServer, RelayNetworkHost, RelayServerConfig};
use engine_runtime::network::transport::{
    NativeClientConfig, NativeNetworkClient, NativeTransportConfig,
};
use engine_runtime::network::*;
use std::net::SocketAddr;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

enum HostCmd {
    Step(mpsc::Sender<Result<u64, String>>),
    Checkpoint(mpsc::Sender<Result<Checkpoint, String>>),
    Stop,
}

struct DrivenRelayHost {
    tx: mpsc::Sender<HostCmd>,
    handle: Option<thread::JoinHandle<Result<(), String>>>,
}

impl DrivenRelayHost {
    fn spawn(host: RelayNetworkHost) -> Self {
        let (tx, rx) = mpsc::channel::<HostCmd>();
        let handle = thread::spawn(move || {
            let mut host = host;
            loop {
                host.pump_once()?;
                match rx.try_recv() {
                    Ok(HostCmd::Step(reply)) => {
                        let _ = reply.send(host.step_and_pump());
                    }
                    Ok(HostCmd::Checkpoint(reply)) => {
                        let _ = reply.send(host.network().simulation().try_checkpoint());
                    }
                    Ok(HostCmd::Stop) | Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                    Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(1)),
                }
            }
        });
        Self {
            tx,
            handle: Some(handle),
        }
    }

    fn step(&self) -> u64 {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx.send(HostCmd::Step(reply_tx)).unwrap();
        reply_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
    }

    fn checkpoint(&self) -> Checkpoint {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx.send(HostCmd::Checkpoint(reply_tx)).unwrap();
        reply_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
    }

    fn stop(mut self) {
        let _ = self.tx.send(HostCmd::Stop);
        if let Some(handle) = self.handle.take() {
            handle.join().unwrap().unwrap();
        }
    }
}

impl Drop for DrivenRelayHost {
    fn drop(&mut self) {
        let _ = self.tx.send(HostCmd::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct RunningRelay {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<Result<(), String>>>,
}

impl RunningRelay {
    fn spawn(config: RelayServerConfig) -> Self {
        let relay = CoopRelayServer::bind(config).unwrap();
        let addr = relay.local_addr();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let handle = thread::spawn(move || relay.serve_until(stop_flag));
        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            handle.join().unwrap().unwrap();
        }
    }
}

impl Drop for RunningRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn two_peer_relayed_coop_converges_with_deltas_and_zero_ticket_leak() {
    let relay = RunningRelay::spawn(RelayServerConfig::default());
    let room_code = "COOP-W13";

    let host = RelayNetworkHost::connect(
        relay.addr,
        room_code,
        fixture::server().unwrap(),
        fixture::scene(),
        81,
        NativeTransportConfig::default(),
    )
    .unwrap();
    assert_eq!(host.room_code(), room_code);
    assert_eq!(host.relay_addr(), relay.addr);
    let driven = DrivenRelayHost::spawn(host);

    let alice_ticket = fixture::ticket("alice");
    let bob_ticket = fixture::ticket("bob");

    let mut alice_net = NativeNetworkClient::connect_via_relay(
        relay.addr,
        room_code,
        NativeClientConfig::default(),
    )
    .unwrap();
    let mut bob_net = NativeNetworkClient::connect_via_relay(
        relay.addr,
        room_code,
        NativeClientConfig::default(),
    )
    .unwrap();

    // Bootstrap over relay returns identical public state and never leaks tickets.
    let alice_boot = alice_net.bootstrap().unwrap();
    let bob_boot = bob_net.bootstrap().unwrap();
    assert_eq!(alice_boot, bob_boot);
    assert_eq!(alice_boot.session_id, "fixture-session");
    assert_eq!(alice_boot.seed, 81);
    let boot_json = serde_json::to_string(&alice_boot).unwrap();
    assert!(!boot_json.contains(&alice_ticket));
    assert!(!boot_json.contains(&bob_ticket));

    // Invalid ticket over relay fails cleanly without echoing the secret.
    let err = alice_net
        .join("alice", &bob_ticket, alice_boot.identity.clone())
        .unwrap_err();
    assert!(!err.contains(&bob_ticket));
    assert!(!err.contains(&alice_ticket));

    let mut alice_sim = engine_runtime::Simulation::from_builder(
        fixture::builder().unwrap(),
        alice_boot.source.clone(),
        alice_boot.seed,
    )
    .unwrap();
    let mut bob_sim = engine_runtime::Simulation::from_builder(
        fixture::builder().unwrap(),
        bob_boot.source.clone(),
        bob_boot.seed,
    )
    .unwrap();

    let alice_welcome = alice_net
        .join("alice", &alice_ticket, alice_boot.identity.clone())
        .unwrap();
    let bob_welcome = bob_net
        .join("bob", &bob_ticket, bob_boot.identity.clone())
        .unwrap();
    let mut alice_pred = PredictedClient::connect(&mut alice_sim, alice_welcome, 2).unwrap();
    let mut bob_pred = PredictedClient::connect(&mut bob_sim, bob_welcome, 2).unwrap();

    // Run 28 ticks with owned actions over the relay + delta PollUpdate.
    let mut alice_deltas = 0usize;
    let mut bob_deltas = 0usize;
    for _ in 0..28 {
        let ap = alice_pred
            .predict(&mut alice_sim, fixture::actions(1.0))
            .unwrap();
        let bp = bob_pred
            .predict(&mut bob_sim, fixture::actions(-0.5))
            .unwrap();

        assert_eq!(
            alice_net.send_input(&alice_ticket, ap).unwrap().admission,
            InputAdmission::Queued
        );
        assert_eq!(
            bob_net.send_input(&bob_ticket, bp).unwrap().admission,
            InputAdmission::Queued
        );

        driven.step();

        let a_ack = alice_pred.acknowledged_frame().unwrap();
        let a_update = alice_net
            .poll_update("alice", &alice_ticket, alice_pred.generation(), Some(a_ack))
            .unwrap();
        if matches!(a_update, FrameUpdate::Delta { .. }) {
            alice_deltas += 1;
        }
        alice_pred.receive_update(&mut alice_sim, a_update).unwrap();

        let b_ack = bob_pred.acknowledged_frame().unwrap();
        let b_update = bob_net
            .poll_update("bob", &bob_ticket, bob_pred.generation(), Some(b_ack))
            .unwrap();
        if matches!(b_update, FrameUpdate::Delta { .. }) {
            bob_deltas += 1;
        }
        bob_pred.receive_update(&mut bob_sim, b_update).unwrap();
    }

    assert!(
        alice_deltas >= 24,
        "expected delta updates for alice, got {alice_deltas}"
    );
    assert!(
        bob_deltas >= 24,
        "expected delta updates for bob, got {bob_deltas}"
    );

    // Drain lead ticks and verify bit-exact convergence across both clients and host.
    for _ in 0..4 {
        driven.step();
    }
    let a_final = alice_net
        .poll("alice", &alice_ticket, alice_pred.generation())
        .unwrap();
    let b_final = bob_net
        .poll("bob", &bob_ticket, bob_pred.generation())
        .unwrap();
    alice_pred.receive(&mut alice_sim, a_final).unwrap();
    bob_pred.receive(&mut bob_sim, b_final).unwrap();

    let server_cp = driven.checkpoint();
    assert_eq!(alice_sim.try_checkpoint().unwrap(), server_cp);
    assert_eq!(bob_sim.try_checkpoint().unwrap(), server_cp);

    let alice_x = alice_sim
        .engine()
        .world()
        .get::<Transform>(fixture::ALICE_ENTITY)
        .unwrap()
        .translation[0];
    let bob_x = bob_sim
        .engine()
        .world()
        .get::<Transform>(fixture::BOB_ENTITY)
        .unwrap()
        .translation[0];
    assert!(alice_x > 1.0, "alice moved +X, got {alice_x}");
    assert!(bob_x < -0.5, "bob moved -X, got {bob_x}");

    alice_net
        .disconnect("alice", &alice_ticket, alice_pred.generation())
        .unwrap();
    bob_net
        .disconnect("bob", &bob_ticket, bob_pred.generation())
        .unwrap();
    driven.stop();
    relay.stop();
}

#[test]
fn duplicate_missing_capacity_and_host_disconnect_cleanup() {
    let config = RelayServerConfig {
        max_rooms: 1,
        max_peers_per_room: 1,
        ..Default::default()
    };
    let relay = RunningRelay::spawn(config);

    // Invalid room code and missing room are rejected cleanly.
    assert!(
        NativeNetworkClient::connect_via_relay(
            relay.addr,
            "bad_room",
            NativeClientConfig::default()
        )
        .is_err()
    );
    let missing_err = NativeNetworkClient::connect_via_relay(
        relay.addr,
        "NOPE-999",
        NativeClientConfig::default(),
    )
    .err()
    .expect("missing room should fail");
    assert!(missing_err.contains("Unknown room"), "{missing_err}");

    // Register ROOM-A1.
    let host = RelayNetworkHost::connect(
        relay.addr,
        "ROOM-A1",
        fixture::server().unwrap(),
        fixture::scene(),
        81,
        NativeTransportConfig::default(),
    )
    .unwrap();
    let driven = DrivenRelayHost::spawn(host);

    // Duplicate room registration is rejected.
    let dup_err = RelayNetworkHost::connect(
        relay.addr,
        "ROOM-A1",
        fixture::server().unwrap(),
        fixture::scene(),
        81,
        NativeTransportConfig::default(),
    )
    .err()
    .expect("duplicate room should fail");
    assert!(dup_err.contains("already registered"), "{dup_err}");

    // Exceeding max_rooms = 1 is rejected.
    let cap_err = RelayNetworkHost::connect(
        relay.addr,
        "ROOM-B2",
        fixture::server().unwrap(),
        fixture::scene(),
        81,
        NativeTransportConfig::default(),
    )
    .err()
    .expect("room capacity overflow should fail");
    assert!(cap_err.contains("capacity"), "{cap_err}");

    // Admit first client, then reject second client over max_peers_per_room = 1.
    let mut client1 = NativeNetworkClient::connect_via_relay(
        relay.addr,
        "ROOM-A1",
        NativeClientConfig::default(),
    )
    .unwrap();
    let _ = client1.bootstrap().unwrap();
    let peer_cap_err = NativeNetworkClient::connect_via_relay(
        relay.addr,
        "ROOM-A1",
        NativeClientConfig::default(),
    )
    .err()
    .expect("peer capacity overflow should fail");
    assert!(peer_cap_err.contains("capacity"), "{peer_cap_err}");

    // Host disconnects -> relay removes room cleanly and client fails fast.
    driven.stop();
    let deadline = Instant::now() + Duration::from_secs(2);
    while client1.bootstrap().is_ok() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        client1.bootstrap().is_err(),
        "client must fail fast after host disconnects"
    );

    // Room code can be cleanly re-registered once the prior host disconnected.
    let mut rehost = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Ok(h) = RelayNetworkHost::connect(
            relay.addr,
            "ROOM-A1",
            fixture::server().unwrap(),
            fixture::scene(),
            81,
            NativeTransportConfig::default(),
        ) {
            rehost = Some(h);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        rehost.is_some(),
        "room code should become available again after host disconnect"
    );
    drop(rehost);
    relay.stop();
}

#[test]
fn relay_host_serve_until_runs_60hz_loop_and_stops_cleanly() {
    let relay = RunningRelay::spawn(RelayServerConfig::default());
    let room_code = "LIVE-60HZ";

    let host = RelayNetworkHost::connect(
        relay.addr,
        room_code,
        fixture::server().unwrap(),
        fixture::scene(),
        81,
        NativeTransportConfig::default(),
    )
    .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let host_thread = thread::spawn(move || host.serve_until(stop_flag));

    let alice_ticket = fixture::ticket("alice");
    let mut alice = NativeNetworkClient::connect_via_relay(
        relay.addr,
        room_code,
        NativeClientConfig::default(),
    )
    .unwrap();
    let boot = alice.bootstrap().unwrap();
    let welcome = alice.join("alice", &alice_ticket, boot.identity).unwrap();
    let start_tick = welcome.checkpoint.tick;

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut observed = start_tick;
    while observed < start_tick + 4 && Instant::now() < deadline {
        let frame = alice
            .poll("alice", &alice_ticket, welcome.generation)
            .unwrap();
        observed = frame.checkpoint.tick;
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        observed >= start_tick + 4,
        "expected relayed 60 Hz host to advance ticks, stuck at {observed}"
    );

    alice
        .disconnect("alice", &alice_ticket, welcome.generation)
        .unwrap();
    stop.store(true, Ordering::Relaxed);
    host_thread.join().unwrap().unwrap();
    relay.stop();
}
