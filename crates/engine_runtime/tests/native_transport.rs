#![cfg(not(target_arch = "wasm32"))]

#[allow(dead_code)]
#[path = "../examples/support/network_fixture.rs"]
mod fixture;

use engine_core::{Checkpoint, Transform};
use engine_runtime::network::transport::{
    MAX_WIRE_FRAME_BYTES, NativeClientConfig, NativeNetworkClient, NativeNetworkHost,
    NativeTransportConfig, WireResponse,
};
use engine_runtime::network::*;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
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
    ConnectionCount(mpsc::Sender<usize>),
    Stop,
}

struct DrivenHost {
    addr: SocketAddr,
    tx: mpsc::Sender<HostCmd>,
    handle: Option<thread::JoinHandle<Result<(), String>>>,
}

impl DrivenHost {
    fn spawn(host: NativeNetworkHost) -> Self {
        let addr = host.local_addr();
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
                    Ok(HostCmd::ConnectionCount(reply)) => {
                        let _ = reply.send(host.connection_count());
                    }
                    Ok(HostCmd::Stop) | Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                    Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(1)),
                }
            }
        });
        Self {
            addr,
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

    fn connection_count(&self) -> usize {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx.send(HostCmd::ConnectionCount(reply_tx)).unwrap();
        reply_rx.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    fn stop(mut self) {
        let _ = self.tx.send(HostCmd::Stop);
        if let Some(handle) = self.handle.take() {
            handle.join().unwrap().unwrap();
        }
    }
}

impl Drop for DrivenHost {
    fn drop(&mut self) {
        let _ = self.tx.send(HostCmd::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn two_peer_tcp_coop_converges_with_delta_updates_and_reconnect() {
    let server = fixture::server().unwrap();
    let host = NativeNetworkHost::bind(
        server,
        fixture::scene(),
        81,
        NativeTransportConfig::default(),
    )
    .unwrap();
    let driven = DrivenHost::spawn(host);

    let alice_ticket = fixture::ticket("alice");
    let bob_ticket = fixture::ticket("bob");

    let mut alice_net =
        NativeNetworkClient::connect(driven.addr, NativeClientConfig::default()).unwrap();
    let mut bob_net =
        NativeNetworkClient::connect(driven.addr, NativeClientConfig::default()).unwrap();

    // Bootstrap must return public scene/identity/seed and NEVER leak any invitation tickets.
    let alice_boot = alice_net.bootstrap().unwrap();
    let bob_boot = bob_net.bootstrap().unwrap();
    assert_eq!(alice_boot, bob_boot);
    assert_eq!(alice_boot.session_id, "fixture-session");
    assert_eq!(alice_boot.seed, 81);
    assert!(!alice_boot.view_mode);
    let boot_json = serde_json::to_string(&alice_boot).unwrap();
    assert!(!boot_json.contains(&alice_ticket));
    assert!(!boot_json.contains(&bob_ticket));

    // Both clients build local simulations from bootstrap and join over persistent TCP.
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

    // Run 36 authoritative ticks with owned actions over persistent TCP + delta PollUpdate.
    let mut alice_deltas = 0usize;
    let mut bob_deltas = 0usize;
    for _ in 0..36 {
        let ap = alice_pred
            .predict(&mut alice_sim, fixture::actions(1.0))
            .unwrap();
        let bp = bob_pred
            .predict(&mut bob_sim, fixture::actions(-0.5))
            .unwrap();

        let ar = alice_net.send_input(&alice_ticket, ap).unwrap();
        let br = bob_net.send_input(&bob_ticket, bp).unwrap();
        assert_eq!(ar.admission, InputAdmission::Queued);
        assert_eq!(br.admission, InputAdmission::Queued);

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
        alice_deltas >= 30,
        "expected delta updates for alice, got {alice_deltas}"
    );
    assert!(
        bob_deltas >= 30,
        "expected delta updates for bob, got {bob_deltas}"
    );

    // Drain remaining lead ticks so both peers settle on identical authoritative state.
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
    assert!(alice_x > 1.0, "alice should advance in +X, got {alice_x}");
    assert!(bob_x < -0.5, "bob should advance in -X, got {bob_x}");

    // Clean disconnect invalidates old generation; reconnect gets a higher generation and converges.
    let old_bob_gen = bob_pred.generation();
    bob_net.disconnect("bob", &bob_ticket, old_bob_gen).unwrap();
    assert!(bob_net.poll("bob", &bob_ticket, old_bob_gen).is_err());

    let bob_rejoin = bob_net
        .join("bob", &bob_ticket, bob_boot.identity.clone())
        .unwrap();
    assert!(bob_rejoin.generation > old_bob_gen);
    let mut bob_reconnected = PredictedClient::connect(&mut bob_sim, bob_rejoin, 2).unwrap();
    let bp = bob_reconnected
        .predict(&mut bob_sim, fixture::actions(0.5))
        .unwrap();
    assert_eq!(
        bob_net.send_input(&bob_ticket, bp).unwrap().admission,
        InputAdmission::Queued
    );
    for _ in 0..3 {
        driven.step();
    }
    let post = bob_net
        .poll("bob", &bob_ticket, bob_reconnected.generation())
        .unwrap();
    bob_reconnected.receive(&mut bob_sim, post).unwrap();
    assert_eq!(bob_sim.try_checkpoint().unwrap(), driven.checkpoint());

    alice_net
        .disconnect("alice", &alice_ticket, alice_pred.generation())
        .unwrap();
    bob_net
        .disconnect("bob", &bob_ticket, bob_reconnected.generation())
        .unwrap();
    driven.stop();
}

#[test]
fn invalid_ticket_oversized_frame_and_connection_cap_rejected() {
    let server = fixture::server().unwrap();
    let config = NativeTransportConfig {
        max_connections: 2,
        ..Default::default()
    };
    let host = NativeNetworkHost::bind(server, fixture::scene(), 81, config).unwrap();
    let driven = DrivenHost::spawn(host);

    let alice_ticket = fixture::ticket("alice");
    let wrong_ticket = fixture::ticket("bob");

    let mut client =
        NativeNetworkClient::connect(driven.addr, NativeClientConfig::default()).unwrap();
    let boot = client.bootstrap().unwrap();

    // Invalid ticket must be rejected without echoing the ticket in the error message.
    let err = client
        .join("alice", &wrong_ticket, boot.identity.clone())
        .unwrap_err();
    assert!(!err.contains(&wrong_ticket));
    assert!(!err.contains(&alice_ticket));

    // Valid join succeeds on the same persistent connection.
    let welcome = client
        .join("alice", &alice_ticket, boot.identity.clone())
        .unwrap();

    // Raw peer sending an oversized length prefix (> MAX_WIRE_FRAME_BYTES) is rejected cleanly
    // without crashing or disrupting the healthy connection.
    {
        let mut raw = TcpStream::connect(driven.addr).unwrap();
        raw.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        raw.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
        let bad_len = (MAX_WIRE_FRAME_BYTES as u32) + 1;
        raw.write_all(&bad_len.to_be_bytes()).unwrap();

        let mut hdr = [0u8; 4];
        raw.read_exact(&mut hdr).unwrap();
        let resp_len = u32::from_be_bytes(hdr) as usize;
        assert!(resp_len > 0 && resp_len < 4096);
        let mut body = vec![0u8; resp_len];
        raw.read_exact(&mut body).unwrap();
        let resp: WireResponse = serde_json::from_slice(&body).unwrap();
        match resp {
            WireResponse::Error { message } => assert!(message.contains("exceeds"), "{message}"),
            other => panic!("expected Error response for oversized frame, got {other:?}"),
        }
    }

    // Wait briefly for host to drop the closed bad connection, then fill max_connections = 2.
    let deadline = Instant::now() + Duration::from_secs(2);
    while driven.connection_count() > 1 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    let mut second =
        NativeNetworkClient::connect(driven.addr, NativeClientConfig::default()).unwrap();
    let _ = second.bootstrap().unwrap();
    assert_eq!(driven.connection_count(), 2);

    // 3rd concurrent connection exceeds max_connections = 2 and receives a bounded Error.
    {
        let mut third =
            NativeNetworkClient::connect(driven.addr, NativeClientConfig::default()).unwrap();
        let err = third.bootstrap().unwrap_err();
        assert!(err.contains("Maximum concurrent"), "{err}");
    }

    // Original healthy peer is completely unaffected.
    driven.step();
    let frame = client
        .poll("alice", &alice_ticket, welcome.generation)
        .unwrap();
    assert_eq!(frame.checkpoint.tick, 1);

    client
        .disconnect("alice", &alice_ticket, welcome.generation)
        .unwrap();
    drop(second);
    driven.stop();
}

#[test]
fn serve_until_runs_authoritative_loop_and_stops_cleanly() {
    let server = fixture::server().unwrap();
    let host = NativeNetworkHost::bind(
        server,
        fixture::scene(),
        81,
        NativeTransportConfig::default(),
    )
    .unwrap();
    let addr = host.local_addr();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let server_thread = thread::spawn(move || host.serve_until(stop_flag));

    let alice_ticket = fixture::ticket("alice");
    let mut alice = NativeNetworkClient::connect(addr, NativeClientConfig::default()).unwrap();
    let boot = alice.bootstrap().unwrap();
    let welcome = alice.join("alice", &alice_ticket, boot.identity).unwrap();
    let start_tick = welcome.checkpoint.tick;

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut observed_tick = start_tick;
    while observed_tick < start_tick + 4 && Instant::now() < deadline {
        let frame = alice
            .poll("alice", &alice_ticket, welcome.generation)
            .unwrap();
        observed_tick = frame.checkpoint.tick;
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        observed_tick >= start_tick + 4,
        "expected serve_until 60 Hz loop to advance ticks, stuck at {observed_tick}"
    );

    alice
        .disconnect("alice", &alice_ticket, welcome.generation)
        .unwrap();
    stop.store(true, Ordering::Relaxed);
    server_thread.join().unwrap().unwrap();
}

#[test]
fn view_mode_join_view_and_poll_view_work_over_tcp() {
    let mut server = fixture::server().unwrap();
    let policy = ReplicationViewPolicy {
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            ViewFields {
                public: vec!["/translation".into()],
                owner: vec![],
            },
        )]),
        resources: BTreeMap::new(),
        public_assets: Default::default(),
    };
    server.configure_view(policy).unwrap();

    let host = NativeNetworkHost::bind(
        server,
        fixture::scene(),
        81,
        NativeTransportConfig::default(),
    )
    .unwrap();
    let driven = DrivenHost::spawn(host);

    let alice_ticket = fixture::ticket("alice");
    let mut client =
        NativeNetworkClient::connect(driven.addr, NativeClientConfig::default()).unwrap();
    let boot = client.bootstrap().unwrap();
    assert!(boot.view_mode);
    let view_identity = boot
        .view_identity
        .expect("view_mode bootstrap must include view_identity");

    let mut view_client = ViewClient::new(boot.session_id.clone(), view_identity.clone()).unwrap();
    let welcome = client
        .join_view("alice", &alice_ticket, view_identity)
        .unwrap();
    let generation = welcome.generation;
    view_client.connect(welcome, 2).unwrap();

    let packet = view_client.input(fixture::actions(1.0)).unwrap();
    assert_eq!(
        client.send_input(&alice_ticket, packet).unwrap().admission,
        InputAdmission::Queued
    );
    driven.step();

    let next_view = client
        .poll_view("alice", &alice_ticket, generation)
        .unwrap();
    view_client.receive(next_view).unwrap();
    assert_eq!(view_client.frame().unwrap().tick, 1);

    client
        .disconnect("alice", &alice_ticket, generation)
        .unwrap();
    driven.stop();
}
