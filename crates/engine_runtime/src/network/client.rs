use super::*;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PredictionReport {
    pub ignored: bool,
    pub authoritative_tick: u64,
    pub predicted_tick: u64,
    pub replayed_ticks: u64,
    pub corrected: bool,
    pub corrections: u64,
    pub pending: usize,
    #[serde(default)]
    pub reloaded_scene: bool,
}
/// Device-side input history. It is deliberately separate from game saves;
/// reconnect starts a new connection generation and fresh authoritative history.
pub struct PredictedClient {
    session: String,
    identity: NetworkIdentity,
    peer: String,
    generation: u64,
    epoch: u64,
    sequence: u64,
    lead: u64,
    last_tick: u64,
    last_checksum: String,
    pending: BTreeMap<u64, InputPacket>,
    corrections: u64,
    authoritative: ServerFrame,
}
impl PredictedClient {
    pub fn connect(sim: &mut Simulation, frame: ServerFrame, lead: u64) -> Result<Self, String> {
        frame_bounds(&frame)?;
        if frame.identity != NetworkIdentity::of(sim) {
            return Err("Network simulation identity mismatch".into());
        }
        if !(1..MAX_FUTURE_TICKS).contains(&lead) {
            return Err("Prediction lead requires1..7 ticks".into());
        }
        let candidate = sim.engine().restored_candidate(frame.checkpoint.clone())?;
        let client = Self {
            session: frame.session.clone(),
            identity: frame.identity.clone(),
            peer: frame.peer.clone(),
            generation: frame.generation,
            epoch: frame.ownership_epoch,
            sequence: frame.received_sequence,
            lead,
            last_tick: frame.checkpoint.tick,
            last_checksum: frame.checkpoint.checksum.clone(),
            pending: BTreeMap::new(),
            corrections: 0,
            authoritative: frame,
        };
        *sim.engine_mut() = candidate;
        Ok(client)
    }
    pub fn peer(&self) -> &str {
        &self.peer
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn predict(
        &mut self,
        sim: &mut Simulation,
        actions: Actions,
    ) -> Result<InputPacket, String> {
        registered_actions(sim, &actions)?;
        if NetworkIdentity::of(sim) != self.identity {
            return Err("Prediction simulation changed".into());
        }
        let target = sim
            .engine()
            .tick()
            .max(self.last_tick.saturating_add(self.lead));
        if target > self.last_tick.saturating_add(MAX_FUTURE_TICKS)
            || self.pending.len() > MAX_FUTURE_TICKS as usize
        {
            return Err("Prediction window full; poll or reconnect before advancing".into());
        }
        let sequence = self
            .sequence
            .checked_add(1)
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Input sequence exhausted")?;
        let packet = InputPacket {
            session: self.session.clone(),
            peer: self.peer.clone(),
            generation: self.generation,
            ownership_epoch: self.epoch,
            sequence,
            tick: target,
            actions,
        };
        // Capture a fast in-memory rollback guard instead of round-tripping JSON
        // checkpoint/restore on every predicted tick.
        let guard = sim.engine().fast_snapshot()?;
        let stepped = (|| -> Result<(), String> {
            while sim.engine().tick() < target {
                let tick = sim.engine().tick();
                step_inputs(
                    sim,
                    NetworkInputs {
                        tick,
                        peers: BTreeMap::new(),
                    },
                )?;
            }
            step_inputs(
                sim,
                NetworkInputs {
                    tick: target,
                    peers: BTreeMap::from([(self.peer.clone(), packet.actions.clone())]),
                },
            )
        })();
        if let Err(error) = stepped {
            let _ = sim.engine_mut().fast_restore(&guard);
            return Err(error);
        }
        self.sequence = sequence;
        self.pending.insert(target, packet.clone());
        Ok(packet)
    }
    pub fn acknowledged_frame(&self) -> Result<String, String> {
        frame_revision(&self.authoritative)
    }
    pub fn authoritative_frame(&self) -> &ServerFrame {
        &self.authoritative
    }
    pub fn receive_update(
        &mut self,
        sim: &mut Simulation,
        update: FrameUpdate,
    ) -> Result<PredictionReport, String> {
        let frame = update.reconstruct(Some(&self.authoritative))?;
        self.receive(sim, frame)
    }
    pub fn receive(
        &mut self,
        sim: &mut Simulation,
        frame: ServerFrame,
    ) -> Result<PredictionReport, String> {
        self.receive_with_authoritative(sim, frame, |_| {})
    }
    /// Reconcile an authoritative `ServerFrame` while observing the restored
    /// authoritative engine once before pending local inputs are replayed, avoiding
    /// duplicate JSON checkpoint restoration in co-op hosts.
    pub fn receive_with_authoritative(
        &mut self,
        sim: &mut Simulation,
        frame: ServerFrame,
        on_authoritative: impl FnOnce(&engine_core::Engine),
    ) -> Result<PredictionReport, String> {
        let fresh = frame.ownership_epoch > self.epoch
            || (frame.ownership_epoch == self.epoch && frame.checkpoint.tick >= self.last_tick);
        let report = self.receive_inner(sim, &frame, on_authoritative)?;
        if fresh {
            self.authoritative = frame;
        }
        Ok(report)
    }
    fn receive_inner(
        &mut self,
        sim: &mut Simulation,
        frame: &ServerFrame,
        on_authoritative: impl FnOnce(&engine_core::Engine),
    ) -> Result<PredictionReport, String> {
        frame_bounds(frame)?;
        if frame.session != self.session
            || frame.peer != self.peer
            || frame.generation != self.generation
            || frame.identity.protocol != self.identity.protocol
            || frame.identity.catalog != self.identity.catalog
            || frame.identity.application != self.identity.application
        {
            return Err(
                "Snapshot belongs to another session, peer, generation or simulation".into(),
            );
        }
        if frame.identity.source != self.identity.source {
            if frame.ownership_epoch <= self.epoch {
                return Err(
                    "Scene revision change requires a strictly newer ownership epoch".into(),
                );
            }
            let base_scene = frame
                .reload_source
                .as_ref()
                .unwrap_or(&frame.checkpoint.scene);
            let mut candidate =
                Simulation::from_checkpoint(base_scene.clone(), frame.checkpoint.clone())?;
            candidate
                .engine_mut()
                .set_validation_policy(sim.engine().validation_policy())?;
            if NetworkIdentity::of(&candidate) != frame.identity {
                return Err("Hot-reloaded simulation identity mismatch".into());
            }
            *sim = candidate;
            self.identity = frame.identity.clone();
            self.epoch = frame.ownership_epoch;
            self.last_tick = frame.checkpoint.tick;
            self.last_checksum = frame.checkpoint.checksum.clone();
            self.pending.clear();
            self.corrections = self
                .corrections
                .saturating_add(1)
                .min(engine_core::MAX_TICK);
            on_authoritative(sim.engine());
            return Ok(self.report(sim, false, 0, true, true));
        }
        if frame.ownership_epoch < self.epoch
            || (frame.ownership_epoch == self.epoch && frame.checkpoint.tick < self.last_tick)
        {
            return Ok(self.report(sim, true, 0, false, false));
        }
        if frame.checkpoint.tick == self.last_tick
            && frame.ownership_epoch == self.epoch
            && frame.checkpoint.checksum == self.last_checksum
            && frame.checkpoint == self.authoritative.checkpoint
        {
            return Ok(self.report(sim, true, 0, false, false));
        }
        let restored = sim.engine().restored_candidate(frame.checkpoint.clone())?;
        if frame.checkpoint.tick == self.last_tick && frame.ownership_epoch == self.epoch {
            if frame.checkpoint.checksum != self.last_checksum {
                return Err("Conflicting authoritative checkpoint for the same tick/epoch".into());
            }
            return Ok(self.report(sim, true, 0, false, false));
        }
        let same_source_reload =
            frame.ownership_epoch > self.epoch && frame.checkpoint.tick < self.last_tick;
        let mut pending = self.pending.clone();
        if frame.ownership_epoch != self.epoch {
            pending.clear();
        } else {
            pending.retain(|tick, _| *tick >= frame.checkpoint.tick);
        }
        let mut candidate = Simulation { engine: restored };
        let end = pending
            .last_key_value()
            .map_or(candidate.engine().tick(), |(tick, _)| {
                tick.saturating_add(1)
            });
        if end.saturating_sub(candidate.engine().tick()) > MAX_FUTURE_TICKS + 1 {
            return Err("Snapshot replay exceeds bounded prediction window".into());
        }
        let mut on_authoritative = Some(on_authoritative);
        let replayed = end - candidate.engine().tick();
        if replayed > 0
            && let Some(observe) = on_authoritative.take()
        {
            observe(candidate.engine());
        }
        while candidate.engine().tick() < end {
            let tick = candidate.engine().tick();
            let peers = pending
                .get(&tick)
                .map(|p| BTreeMap::from([(self.peer.clone(), p.actions.clone())]))
                .unwrap_or_default();
            step_inputs(&mut candidate, NetworkInputs { tick, peers })?;
        }
        // Local reconciliation equality check between the predicted engine and the
        // authoritative replayed candidate in the same process: use the O(dirty)
        // 32-byte Merkle `fast_state_hash()` (zero hex formatting, zero sequential
        // full-world SHA-256) while keeping wire/receipt `Checkpoint.checksum` and
        // `frame_revision` hashes 100% canonical and bit-identical.
        let corrected = same_source_reload
            || (sim.engine().tick() == candidate.engine().tick()
                && sim.engine().fast_state_hash()? != candidate.engine().fast_state_hash()?);
        *sim.engine_mut() = candidate.engine;
        if let Some(observe) = on_authoritative.take() {
            observe(sim.engine());
        }
        self.pending = pending;
        self.last_tick = frame.checkpoint.tick;
        self.last_checksum = frame.checkpoint.checksum.clone();
        self.epoch = frame.ownership_epoch;
        if corrected {
            self.corrections = self
                .corrections
                .saturating_add(1)
                .min(engine_core::MAX_TICK);
        }
        Ok(self.report(sim, false, replayed, corrected, same_source_reload))
    }
    fn report(
        &self,
        sim: &Simulation,
        ignored: bool,
        replayed_ticks: u64,
        corrected: bool,
        reloaded_scene: bool,
    ) -> PredictionReport {
        PredictionReport {
            ignored,
            authoritative_tick: self.last_tick,
            predicted_tick: sim.engine().tick(),
            replayed_ticks,
            corrected,
            corrections: self.corrections,
            pending: self.pending.len(),
            reloaded_scene,
        }
    }
}
pub(super) fn frame_bounds(f: &ServerFrame) -> Result<(), String> {
    if !valid_session(&f.session)
        || !valid_peer(&f.peer)
        || f.identity.protocol != PROTOCOL
        || f.generation == 0
        || [
            f.generation,
            f.ownership_epoch,
            f.presentation_epoch,
            f.received_sequence,
            f.applied_sequence,
            f.late_inputs,
        ]
        .iter()
        .any(|v| *v > engine_core::MAX_TICK)
        || f.applied_sequence > f.received_sequence
        || f.connected.len() > MAX_PEERS
        || f.connected.iter().any(|p| !valid_peer(p))
        || !f.connected.contains(&f.peer)
        || crate::encoded_json_len(f)? > MAX_STATE_BYTES
    {
        return Err("Invalid bounded server frame".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};
    use serde_json::json;

    const ALICE_ID: &str = "c11e0000-0000-4000-8000-000000000001";
    const BOB_ID: &str = "c11e0000-0000-4000-8000-000000000002";

    fn prediction_scene(extra_entities: usize) -> engine_model::Scene {
        let mut entities = serde_json::Map::new();
        entities.insert(
            ALICE_ID.into(),
            json!({
                "label": "Alice",
                "components": {
                    "engine.transform3d@1": Transform::default(),
                    NETWORK_OWNER: { "peer": "alice" }
                }
            }),
        );
        entities.insert(
            BOB_ID.into(),
            json!({
                "label": "Bob",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [0.0, 2.0, 0.0],
                        ..Default::default()
                    },
                    NETWORK_OWNER: { "peer": "bob" }
                }
            }),
        );
        for idx in 0..extra_entities {
            let id = format!("c11e0000-0000-4000-8000-{:012x}", idx + 10);
            entities.insert(
                id,
                json!({
                    "label": format!("Prop-{idx}"),
                    "components": {
                        "engine.transform3d@1": Transform {
                            translation: [(idx % 64) as f32, 0.0, (idx / 64) as f32],
                            ..Default::default()
                        }
                    }
                }),
            );
        }
        serde_json::from_value(json!({
            "schema_version": 1,
            "id": "c11e0000-0000-4000-8000-000000000000",
            "label": "PredictedClient fast_state_hash fixture",
            "entities": entities
        }))
        .unwrap()
    }

    fn prediction_sim(extra_entities: usize) -> Simulation {
        let mut b = EngineBuilder::new();
        b.set_application_identity(&engine_core::canonical_hash(&"client-fast-hash-v1").unwrap())
            .unwrap();
        b.add_plugin(NetworkPlugin).unwrap();
        b.register_action("move_x", "Horizontal motion", -1.0, 1.0)
            .unwrap();
        b.add_system(
            SystemDescriptor::new("fixture.client_motion")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |w, c| {
                for id in w.query::<NetworkOwner>() {
                    let dx = owned_action(w, &id, "move_x");
                    let t = w
                        .get_mut::<Transform>(&id)
                        .ok_or("Missing client fixture transform")?;
                    t.translation[0] += dx * c.dt * 4.0;
                }
                Ok(())
            },
        )
        .unwrap();
        Simulation::from_builder(b, prediction_scene(extra_entities), 77).unwrap()
    }

    #[test]
    fn predicted_client_fast_state_hash_reconciliation_detects_single_entity_divergence_and_preserves_canonical_receipts()
     {
        let alice_ticket = "alice-fast-hash-ticket-0123456789abcdef0123456789";
        let bob_ticket = "bob-fast-hash-ticket-0123456789abcdef0123456789ab";
        let tickets = BTreeMap::from([
            ("alice".into(), alice_ticket.into()),
            ("bob".into(), bob_ticket.into()),
        ]);
        let mut server =
            NetworkServer::new(prediction_sim(64), "pred-fast".into(), tickets).unwrap();
        let mut alice_sim = prediction_sim(64);
        let id = NetworkIdentity::of(&alice_sim);
        let welcome = server.connect("alice", alice_ticket, &id).unwrap();
        let bob_welcome = server.connect("bob", bob_ticket, &id).unwrap();
        let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 1).unwrap();

        // 1) Matching prediction (only Alice moves; Bob is idle) -> zero correction.
        let pkt0 = alice
            .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
            .unwrap();
        assert_eq!(
            server.submit(alice_ticket, pkt0).unwrap(),
            InputAdmission::Queued
        );
        // Step server twice to reach tick 2 (alice predicted tick 1, so engine tick == 2).
        server.tick().unwrap();
        server.tick().unwrap();
        let frame0 = server
            .poll("alice", alice_ticket, alice.generation())
            .unwrap();
        assert_eq!(
            frame0.checkpoint.checksum,
            server.simulation().try_checkpoint().unwrap().checksum
        );
        let rep0 = alice.receive(&mut alice_sim, frame0).unwrap();
        assert!(
            !rep0.corrected,
            "matching prediction must not flag a correction"
        );
        assert_eq!(rep0.corrections, 0);
        assert_eq!(
            alice_sim.engine().state_hash().unwrap(),
            server.simulation().engine().state_hash().unwrap()
        );

        // 2) Divergent remote action (Bob moves on tick 3 while Alice only predicted herself)
        // -> single-entity divergence detected by `fast_state_hash()`!
        let pkt1 = alice
            .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
            .unwrap();
        let bob_pkt = InputPacket {
            session: bob_welcome.session.clone(),
            peer: "bob".into(),
            generation: bob_welcome.generation,
            ownership_epoch: bob_welcome.ownership_epoch,
            sequence: 1,
            tick: pkt1.tick,
            actions: BTreeMap::from([("move_x".into(), -0.5)]),
        };
        assert_eq!(
            server.submit(alice_ticket, pkt1).unwrap(),
            InputAdmission::Queued
        );
        assert_eq!(
            server.submit(bob_ticket, bob_pkt).unwrap(),
            InputAdmission::Queued
        );
        // Step server through both the idle lead tick and `pkt1.tick` where Bob's input applies.
        server.tick().unwrap();
        server.tick().unwrap();
        let frame1 = server
            .poll("alice", alice_ticket, alice.generation())
            .unwrap();
        let expected_canonical = server.simulation().engine().state_hash().unwrap();
        let expected_cp_checksum = server.simulation().try_checkpoint().unwrap().checksum;
        let rep1 = alice.receive(&mut alice_sim, frame1).unwrap();
        assert!(
            rep1.corrected,
            "single-entity divergence must be detected via fast_state_hash()"
        );
        assert_eq!(rep1.corrections, 1);
        assert_eq!(alice_sim.engine().state_hash().unwrap(), expected_canonical);
        assert_eq!(
            alice_sim.try_checkpoint().unwrap().checksum,
            expected_cp_checksum
        );
        assert_eq!(
            alice_sim.engine().fast_state_hash().unwrap(),
            server.simulation().engine().fast_state_hash().unwrap()
        );
    }

    fn hot_reload_app_factory() -> Result<EngineBuilder, String> {
        let mut b = EngineBuilder::new();
        b.set_application_identity(&engine_core::canonical_hash(&"client-hot-reload-v1")?)?;
        b.add_plugin(NetworkPlugin)?;
        b.register_action("move_x", "Horizontal motion", -1.0, 1.0)?;
        b.add_system(
            SystemDescriptor::new("fixture.hot_reload_motion")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |w, c| {
                for id in w.query::<NetworkOwner>() {
                    let dx = owned_action(w, &id, "move_x");
                    let t = w
                        .get_mut::<Transform>(&id)
                        .ok_or("Missing hot-reload fixture transform")?;
                    t.translation[0] += dx * c.dt * 4.0;
                }
                Ok(())
            },
        )?;
        Ok(b)
    }

    fn hot_reload_scene_v(label: &str, extra_entities: usize, alice_x: f32) -> engine_model::Scene {
        let mut scene = prediction_scene(extra_entities);
        scene.label = label.into();
        if let Some(alice) = scene.entities.get_mut(ALICE_ID) {
            alice.components.insert(
                "engine.transform3d@1".into(),
                serde_json::to_value(Transform {
                    translation: [alice_x, 0.0, 0.0],
                    ..Default::default()
                })
                .unwrap(),
            );
        }
        scene
    }

    #[test]
    fn two_peer_synchronized_hot_reload_converges_and_drops_stale_inputs() {
        std::thread::spawn(|| {
            crate::install_application(hot_reload_app_factory).unwrap();

            let alice_ticket = "alice-hot-reload-ticket-0123456789abcdef012345678";
            let bob_ticket = "bob-hot-reload-ticket-0123456789abcdef0123456789a";
            let tickets = BTreeMap::from([
                ("alice".into(), alice_ticket.into()),
                ("bob".into(), bob_ticket.into()),
            ]);
            let scene_v1 = hot_reload_scene_v("Scene V1", 1, 0.0);
            let rev_v1 = scene_v1.revision();

            let mut server = NetworkServer::new(
                Simulation::new(scene_v1.clone(), 77).unwrap(),
                "hot-reload-sync".into(),
                tickets,
            )
            .unwrap();
            let mut alice_sim = Simulation::new(scene_v1.clone(), 77).unwrap();
            let mut bob_sim = Simulation::new(scene_v1, 77).unwrap();
            let id = NetworkIdentity::of(&alice_sim);
            let alice_welcome = server.connect("alice", alice_ticket, &id).unwrap();
            let bob_welcome = server.connect("bob", bob_ticket, &id).unwrap();
            let prev_pres_epoch = alice_welcome.presentation_epoch;
            let mut alice = PredictedClient::connect(&mut alice_sim, alice_welcome, 2).unwrap();
            let mut bob = PredictedClient::connect(&mut bob_sim, bob_welcome, 2).unwrap();

            // Pre-reload ticks in lockstep.
            for _ in 0..4 {
                let pa = alice
                    .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
                    .unwrap();
                let pb = bob
                    .predict(&mut bob_sim, BTreeMap::from([("move_x".into(), -0.5)]))
                    .unwrap();
                assert_eq!(
                    server.submit(alice_ticket, pa).unwrap(),
                    InputAdmission::Queued
                );
                assert_eq!(
                    server.submit(bob_ticket, pb).unwrap(),
                    InputAdmission::Queued
                );
                server.tick().unwrap();
                let ua = server
                    .poll_update(
                        "alice",
                        alice_ticket,
                        alice.generation(),
                        Some(&alice.acknowledged_frame().unwrap()),
                    )
                    .unwrap();
                let ub = server
                    .poll_update(
                        "bob",
                        bob_ticket,
                        bob.generation(),
                        Some(&bob.acknowledged_frame().unwrap()),
                    )
                    .unwrap();
                assert!(
                    !alice
                        .receive_update(&mut alice_sim, ua)
                        .unwrap()
                        .reloaded_scene
                );
                assert!(!bob.receive_update(&mut bob_sim, ub).unwrap().reloaded_scene);
            }

            // Capture a stale pre-reload input packet before the host hot-reloads.
            let stale_pkt = alice
                .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
                .unwrap();

            // Host hot-reloads to Scene V2 with extra entities & shifted starting pose.
            let scene_v2 = hot_reload_scene_v("Scene V2", 4, 3.5);
            let expected_rev_v2 = scene_v2.revision();
            assert_ne!(expected_rev_v2, rev_v1);
            let returned_rev = server.hot_reload_scene(scene_v2).unwrap();
            assert_eq!(returned_rev, expected_rev_v2);
            assert_eq!(server.identity().source, expected_rev_v2);

            // Stale pre-reload packet must be rejected by the host.
            assert!(server.submit(alice_ticket, stale_pkt).is_err());

            // Alice polls immediately at tick 0 -> receives full frame with reloaded_scene == true.
            let update_a = server
                .poll_update(
                    "alice",
                    alice_ticket,
                    alice.generation(),
                    Some(&alice.acknowledged_frame().unwrap()),
                )
                .unwrap();
            let FrameUpdate::Full { frame: ref fa } = update_a else {
                panic!("hot-reload must publish a full ServerFrame");
            };
            assert!(fa.ownership_epoch > 0);
            assert!(fa.presentation_epoch > prev_pres_epoch);
            let rep_a = alice.receive_update(&mut alice_sim, update_a).unwrap();
            assert!(rep_a.reloaded_scene);
            assert!(rep_a.corrected);
            assert!(!rep_a.ignored);
            assert_eq!(rep_a.pending, 0);
            assert_eq!(alice_sim.engine().scene_revision(), expected_rev_v2);
            assert_eq!(
                alice_sim.engine().state_hash().unwrap(),
                server.simulation().engine().state_hash().unwrap()
            );

            // Advance host 2 ticks BEFORE Bob polls (testing reload_source with tick > 0!).
            let pa_post = alice
                .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 0.75)]))
                .unwrap();
            assert_eq!(
                server.submit(alice_ticket, pa_post).unwrap(),
                InputAdmission::Queued
            );
            server.tick().unwrap();
            server.tick().unwrap();
            server.tick().unwrap();

            let update_b = server
                .poll_update(
                    "bob",
                    bob_ticket,
                    bob.generation(),
                    Some(&bob.acknowledged_frame().unwrap()),
                )
                .unwrap();
            let rep_b = bob.receive_update(&mut bob_sim, update_b).unwrap();
            assert!(rep_b.reloaded_scene);
            assert!(rep_b.corrected);
            assert_eq!(rep_b.pending, 0);
            assert_eq!(bob_sim.engine().scene_revision(), expected_rev_v2);
            assert_eq!(
                bob_sim.engine().state_hash().unwrap(),
                server.simulation().engine().state_hash().unwrap()
            );

            // Simulate post-reload inputs from both peers in bit-exact lockstep.
            for _ in 0..8 {
                let pa = alice
                    .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
                    .unwrap();
                let pb = bob
                    .predict(&mut bob_sim, BTreeMap::from([("move_x".into(), -0.25)]))
                    .unwrap();
                assert_eq!(
                    server.submit(alice_ticket, pa).unwrap(),
                    InputAdmission::Queued
                );
                assert_eq!(
                    server.submit(bob_ticket, pb).unwrap(),
                    InputAdmission::Queued
                );
                server.tick().unwrap();
                let ua = server
                    .poll_update(
                        "alice",
                        alice_ticket,
                        alice.generation(),
                        Some(&alice.acknowledged_frame().unwrap()),
                    )
                    .unwrap();
                let ub = server
                    .poll_update(
                        "bob",
                        bob_ticket,
                        bob.generation(),
                        Some(&bob.acknowledged_frame().unwrap()),
                    )
                    .unwrap();
                assert!(
                    !alice
                        .receive_update(&mut alice_sim, ua)
                        .unwrap()
                        .reloaded_scene
                );
                assert!(!bob.receive_update(&mut bob_sim, ub).unwrap().reloaded_scene);
            }
            for _ in 0..4 {
                server.tick().unwrap();
                let fa = server
                    .poll("alice", alice_ticket, alice.generation())
                    .unwrap();
                let fb = server.poll("bob", bob_ticket, bob.generation()).unwrap();
                alice.receive(&mut alice_sim, fa).unwrap();
                bob.receive(&mut bob_sim, fb).unwrap();
            }

            let expected_hash = server.simulation().engine().state_hash().unwrap();
            assert_eq!(alice_sim.engine().state_hash().unwrap(), expected_hash);
            assert_eq!(bob_sim.engine().state_hash().unwrap(), expected_hash);
            assert_eq!(alice_sim.engine().scene_revision(), expected_rev_v2);
            assert_eq!(bob_sim.engine().scene_revision(), expected_rev_v2);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn failed_hot_reload_scene_rolls_back_cleanly_without_disturbing_peers() {
        std::thread::spawn(|| {
            crate::install_application(hot_reload_app_factory).unwrap();

            let alice_ticket = "alice-rollback-ticket-0123456789abcdef0123456789a";
            let bob_ticket = "bob-rollback-ticket-0123456789abcdef0123456789abc";
            let tickets = BTreeMap::from([
                ("alice".into(), alice_ticket.into()),
                ("bob".into(), bob_ticket.into()),
            ]);
            let scene_v1 = hot_reload_scene_v("Stable Scene", 1, 0.0);
            let rev_v1 = scene_v1.revision();

            let mut server = NetworkServer::new(
                Simulation::new(scene_v1.clone(), 77).unwrap(),
                "hot-reload-rollback".into(),
                tickets,
            )
            .unwrap();
            let mut alice_sim = Simulation::new(scene_v1, 77).unwrap();
            let id = NetworkIdentity::of(&alice_sim);
            let welcome = server.connect("alice", alice_ticket, &id).unwrap();
            let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 1).unwrap();
            server.tick().unwrap();
            let hash_before = server.simulation().engine().state_hash().unwrap();

            // 1) Unknown NetworkOwner peer ("charlie") -> rejected cleanly.
            let mut unknown_owner_scene = hot_reload_scene_v("Unknown Owner", 1, 1.0);
            unknown_owner_scene.entities.insert(
                "c11e0000-0000-4000-8000-000000000099".into(),
                serde_json::from_value(json!({
                    "label": "Charlie",
                    "components": {
                        "engine.transform3d@1": Transform::default(),
                        NETWORK_OWNER: { "peer": "charlie" }
                    }
                }))
                .unwrap(),
            );
            assert!(server.hot_reload_scene(unknown_owner_scene).is_err());

            // 2) Unknown/bad component -> rejected cleanly.
            let mut bad_component_scene = hot_reload_scene_v("Bad Component", 1, 1.0);
            bad_component_scene
                .entities
                .get_mut(ALICE_ID)
                .unwrap()
                .components
                .insert("unknown.bogus@99".into(), json!({"x": 1}));
            assert!(server.hot_reload_scene(bad_component_scene).is_err());

            // Live host state and connected peer are completely undisturbed.
            assert_eq!(server.identity().source, rev_v1);
            assert_eq!(
                server.simulation().engine().state_hash().unwrap(),
                hash_before
            );
            let frame = server
                .poll("alice", alice_ticket, alice.generation())
                .unwrap();
            assert_eq!(frame.ownership_epoch, 0);
            let rep = alice.receive(&mut alice_sim, frame).unwrap();
            assert!(!rep.reloaded_scene);
            assert_eq!(alice_sim.engine().state_hash().unwrap(), hash_before);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn same_epoch_scene_revision_mismatch_is_strictly_rejected() {
        std::thread::spawn(|| {
            crate::install_application(hot_reload_app_factory).unwrap();

            let alice_ticket = "alice-epoch-guard-ticket-0123456789abcdef01234567";
            let bob_ticket = "bob-epoch-guard-ticket-0123456789abcdef0123456789";
            let tickets = BTreeMap::from([
                ("alice".into(), alice_ticket.into()),
                ("bob".into(), bob_ticket.into()),
            ]);
            let scene_v1 = hot_reload_scene_v("Epoch Guard V1", 1, 0.0);
            let scene_v2 = hot_reload_scene_v("Epoch Guard V2", 2, 1.0);
            let rev_v1 = scene_v1.revision();

            let mut server = NetworkServer::new(
                Simulation::new(scene_v1.clone(), 77).unwrap(),
                "epoch-guard".into(),
                tickets,
            )
            .unwrap();
            let mut alice_sim = Simulation::new(scene_v1, 77).unwrap();
            let id = NetworkIdentity::of(&alice_sim);
            let welcome = server.connect("alice", alice_ticket, &id).unwrap();
            let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 1).unwrap();

            // Craft a spoofed frame with a different scene revision at the SAME ownership_epoch.
            let mut forged = server
                .poll("alice", alice_ticket, alice.generation())
                .unwrap();
            let v2_sim = Simulation::new(scene_v2, 77).unwrap();
            forged.identity.source = v2_sim.engine().scene_revision().to_owned();
            forged.checkpoint = v2_sim.try_checkpoint().unwrap();
            assert_eq!(forged.ownership_epoch, 0);

            let err = alice.receive(&mut alice_sim, forged).unwrap_err();
            assert!(
                err.contains("ownership epoch"),
                "expected ownership epoch error, got: {err}"
            );
            assert_eq!(alice_sim.engine().scene_revision(), rev_v1);
            assert_eq!(alice.authoritative_frame().identity.source, rev_v1);
        })
        .join()
        .unwrap();
    }
}
