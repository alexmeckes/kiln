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
        let fresh = frame.checkpoint.tick >= self.last_tick && frame.ownership_epoch >= self.epoch;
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
            || frame.identity != self.identity
        {
            return Err(
                "Snapshot belongs to another session, peer, generation or simulation".into(),
            );
        }
        if frame.checkpoint.tick < self.last_tick || frame.ownership_epoch < self.epoch {
            return Ok(self.report(sim, true, 0, false));
        }
        if frame.checkpoint.tick == self.last_tick
            && frame.ownership_epoch == self.epoch
            && frame.checkpoint.checksum == self.last_checksum
            && frame.checkpoint == self.authoritative.checkpoint
        {
            return Ok(self.report(sim, true, 0, false));
        }
        let restored = sim.engine().restored_candidate(frame.checkpoint.clone())?;
        if frame.checkpoint.tick == self.last_tick && frame.ownership_epoch == self.epoch {
            if frame.checkpoint.checksum != self.last_checksum {
                return Err("Conflicting authoritative checkpoint for the same tick/epoch".into());
            }
            return Ok(self.report(sim, true, 0, false));
        }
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
        let corrected = sim.engine().tick() == candidate.engine().tick()
            && sim.engine().fast_state_hash()? != candidate.engine().fast_state_hash()?;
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
        Ok(self.report(sim, false, replayed, corrected))
    }
    fn report(
        &self,
        sim: &Simulation,
        ignored: bool,
        replayed_ticks: u64,
        corrected: bool,
    ) -> PredictionReport {
        PredictionReport {
            ignored,
            authoritative_tick: self.last_tick,
            predicted_tick: sim.engine().tick(),
            replayed_ticks,
            corrected,
            corrections: self.corrections,
            pending: self.pending.len(),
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
}
