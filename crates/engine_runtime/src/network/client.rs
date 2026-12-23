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
        let corrected = sim.engine().tick() == candidate.engine().tick()
            && sim.engine().state_hash()? != candidate.engine().state_hash()?;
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
