use super::*;
/// A private-view client never restores server checkpoints or executes server
/// gameplay. It submits owned input and consumes explicitly projected state.
pub struct ViewClient {
    session: String,
    identity: ViewIdentity,
    frame: Option<ViewFrame>,
    sequence: u64,
    next_tick: u64,
    lead: u64,
}
impl ViewClient {
    pub fn new(session: String, identity: ViewIdentity) -> Result<Self, String> {
        identity.validate()?;
        if !valid_session(&session) {
            return Err("Invalid view bootstrap identity".into());
        }
        Ok(Self {
            session,
            identity,
            frame: None,
            sequence: 0,
            next_tick: 0,
            lead: 2,
        })
    }
    pub fn identity(&self) -> &ViewIdentity {
        &self.identity
    }
    pub fn frame(&self) -> Result<&ViewFrame, String> {
        self.frame
            .as_ref()
            .ok_or_else(|| "View is not connected".into())
    }
    pub fn connect(&mut self, frame: ViewFrame, lead: u64) -> Result<(), String> {
        frame.validate()?;
        if frame.session != self.session
            || frame.identity != self.identity
            || !(1..MAX_FUTURE_TICKS).contains(&lead)
        {
            return Err("View connection identity or input lead mismatch".into());
        }
        self.sequence = frame.received_sequence;
        self.next_tick = frame.tick;
        self.lead = lead;
        self.frame = Some(frame);
        Ok(())
    }
    pub fn receive(&mut self, frame: ViewFrame) -> Result<PredictionReport, String> {
        frame.validate()?;
        let old = self.frame()?;
        if frame.session != self.session
            || frame.identity != self.identity
            || frame.peer != old.peer
            || frame.generation != old.generation
        {
            return Err("View belongs to another session, policy, peer or generation".into());
        }
        if frame.revision == old.revision && frame.checksum != old.checksum {
            return Err("Conflicting view for the same revision".into());
        }
        let ignored = frame.revision <= old.revision
            || frame.tick < old.tick
            || frame.ownership_epoch < old.ownership_epoch;
        if !ignored {
            if frame.ownership_epoch != old.ownership_epoch {
                self.next_tick = frame.tick;
            }
            self.frame = Some(frame);
        }
        let frame = self.frame()?;
        Ok(PredictionReport {
            ignored,
            authoritative_tick: frame.tick,
            predicted_tick: frame.tick,
            replayed_ticks: 0,
            corrected: false,
            corrections: 0,
            pending: 0,
            reloaded_scene: false,
            world_correction_distance_m: 0.0,
            platform_correction_distance_m: 0.0,
        })
    }
    pub fn input(&mut self, actions: Actions) -> Result<InputPacket, String> {
        validate_actions(&actions)?;
        let frame = self.frame()?;
        if frame
            .world
            .as_ref()
            .is_some_and(|w| w.phase != crate::session::SessionPhase::Active)
        {
            return Err("World travel is awaiting admission".into());
        }
        let tick = self.next_tick.max(frame.tick.saturating_add(self.lead));
        if tick > engine_core::MAX_TICK || tick > frame.tick.saturating_add(MAX_FUTURE_TICKS) {
            return Err("View input window full; poll before advancing".into());
        }
        let sequence = self
            .sequence
            .checked_add(1)
            .filter(|s| *s <= engine_core::MAX_TICK)
            .ok_or("View input sequence exhausted")?;
        let packet = InputPacket {
            session: self.session.clone(),
            peer: frame.peer.clone(),
            generation: frame.generation,
            ownership_epoch: frame.ownership_epoch,
            sequence,
            tick,
            actions,
        };
        self.sequence = sequence;
        self.next_tick = tick.saturating_add(1);
        Ok(packet)
    }
    pub fn disconnect(&mut self) {
        self.frame = None;
        self.sequence = 0;
        self.next_tick = 0;
    }
}
