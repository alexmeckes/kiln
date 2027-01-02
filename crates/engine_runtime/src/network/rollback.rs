//! Deterministic rollback and resimulation window for fast-action netcode.
//!
//! Works identically on native and `wasm32` targets (pure deterministic state,
//! zero platform dependencies):
//! - Bounded checkpoint ring buffer (`1..=30` ticks, `MAX_ROLLBACK_TICKS = 30`).
//! - Predicts missing remote peer inputs via causal repeat-last-confirmed input.
//! - On late remote input arrival, compares exact action bits against what was
//!   predicted: matching predictions trigger zero rollbacks, while divergent
//!   inputs atomically restore the saved checkpoint at the earliest mispredicted
//!   tick and resimulate forward deterministically.

use super::{
    Actions, MAX_PEERS, NETWORK_INPUTS, NetworkInputs, registered_actions, step_inputs, valid_peer,
};
use crate::Simulation;
use engine_core::FastSnapshotRing;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Upper bound on rollback history window in simulation ticks (0.5s at 60Hz).
pub const MAX_ROLLBACK_TICKS: usize = 30;

/// Diagnostic receipt returned when applying confirmed remote inputs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackReport {
    /// True if at least one tick had to be restored and resimulated.
    pub rolled_back: bool,
    /// Earliest tick restored when a rollback occurred.
    pub from_tick: Option<u64>,
    /// Number of simulation ticks resimulated to return to `current_tick`.
    pub resimulated_ticks: u64,
    /// Number of mispredicted `(peer, tick)` frames resolved in this call.
    pub mispredictions: u64,
}

/// Deterministic peer-to-peer / client-side rollback session owning a `Simulation`
/// and a bounded checkpoint + input prediction history.
pub struct RollbackSession {
    simulation: Simulation,
    local_peer: String,
    remote_peers: BTreeSet<String>,
    max_rollback_ticks: usize,
    snapshots: FastSnapshotRing,
    local_inputs: BTreeMap<u64, Actions>,
    remote_predicted: BTreeMap<String, BTreeMap<u64, Actions>>,
    remote_confirmed: BTreeMap<String, BTreeMap<u64, Actions>>,
    last_confirmed_by_peer: BTreeMap<String, (u64, Actions)>,
    desync_tracking: bool,
    fast_hashes: BTreeMap<u64, [u8; 32]>,
    total_rollbacks: u64,
    total_mispredictions: u64,
}

impl RollbackSession {
    /// Creates a new deterministic rollback session with a bounded `1..=30` tick window.
    pub fn new(
        mut simulation: Simulation,
        local_peer: String,
        remote_peers: Vec<String>,
        max_rollback_ticks: usize,
    ) -> Result<Self, String> {
        if !(1..=MAX_ROLLBACK_TICKS).contains(&max_rollback_ticks) {
            return Err(format!(
                "Rollback window must be within 1..={MAX_ROLLBACK_TICKS} ticks"
            ));
        }
        if !valid_peer(&local_peer) {
            return Err("Invalid local rollback peer name".into());
        }
        if simulation
            .engine()
            .world()
            .resource::<NetworkInputs>()
            .is_none()
        {
            return Err(format!(
                "Rollback simulation must register {NETWORK_INPUTS} via NetworkPlugin"
            ));
        }
        let mut remotes = BTreeSet::new();
        for peer in remote_peers {
            if !valid_peer(&peer) {
                return Err("Invalid remote rollback peer name".into());
            }
            if peer == local_peer {
                return Err("Remote peer list cannot contain local_peer".into());
            }
            if !remotes.insert(peer) {
                return Err("Remote peer list contains duplicate peer name".into());
            }
        }
        if 1 + remotes.len() > MAX_PEERS {
            return Err(format!(
                "Rollback session supports at most {MAX_PEERS} total peers"
            ));
        }
        // As for `NetworkServer`: an offline player may hand us a world between
        // scheduled checks. Prove it before it is presented, captured or shared.
        simulation.engine_mut().validate_full()?;
        simulation
            .engine_mut()
            .set_validation_policy(engine_core::ValidationPolicy::Full)?;
        Ok(Self {
            simulation,
            local_peer,
            remote_peers: remotes,
            max_rollback_ticks,
            snapshots: FastSnapshotRing::new(max_rollback_ticks + 1),
            local_inputs: BTreeMap::new(),
            remote_predicted: BTreeMap::new(),
            remote_confirmed: BTreeMap::new(),
            last_confirmed_by_peer: BTreeMap::new(),
            desync_tracking: false,
            fast_hashes: BTreeMap::new(),
            total_rollbacks: 0,
            total_mispredictions: 0,
        })
    }

    pub fn simulation(&self) -> &Simulation {
        &self.simulation
    }

    pub fn simulation_mut(&mut self) -> &mut Simulation {
        &mut self.simulation
    }

    pub fn local_peer(&self) -> &str {
        &self.local_peer
    }

    pub fn remote_peers(&self) -> &BTreeSet<String> {
        &self.remote_peers
    }

    pub fn max_rollback_ticks(&self) -> usize {
        self.max_rollback_ticks
    }

    /// Read-only view of the bounded in-memory [`FastSnapshotRing`] backing rollback rewind.
    pub fn snapshot_ring(&self) -> &FastSnapshotRing {
        &self.snapshots
    }

    pub fn current_tick(&self) -> u64 {
        self.simulation.engine().tick()
    }

    pub fn total_rollbacks(&self) -> u64 {
        self.total_rollbacks
    }

    pub fn total_mispredictions(&self) -> u64 {
        self.total_mispredictions
    }

    /// Returns the deterministic checkpoint checksum (`state_hash`) of the current simulation state.
    ///
    /// Canonical wire/persisted receipt checksum matching `Checkpoint::checksum`. For hot-path
    /// per-tick local desync checks between peers running the same engine build, prefer
    /// [`Self::fast_state_hash`] or [`Self::verify_fast_state_hash`].
    pub fn state_hash(&self) -> Result<String, String> {
        Ok(self.simulation.try_checkpoint()?.checksum)
    }

    /// Returns the deterministic O(dirty) 32-byte Merkle-chunk state fingerprint of the
    /// current simulation state (zero JSON serialization, zero hex formatting).
    pub fn fast_state_hash(&self) -> Result<[u8; 32], String> {
        self.simulation.engine().fast_state_hash()
    }

    /// Lowercase hexadecimal representation of [`Self::fast_state_hash`].
    pub fn fast_state_hash_hex(&self) -> Result<String, String> {
        self.simulation.engine().fast_state_hash_hex()
    }

    /// Compares the current simulation state against `expected` using O(dirty) 32-byte
    /// Merkle-chunk hashing. Returns `Ok(true)` when states match and `Ok(false)` on desync.
    pub fn verify_fast_state_hash(&self, expected: &[u8; 32]) -> Result<bool, String> {
        Ok(self.fast_state_hash()? == *expected)
    }

    /// Enables or disables bounded per-tick O(dirty) [`Self::fast_state_hash`] recording
    /// across the rollback window for asynchronous confirmed-tick peer desync verification.
    pub fn set_desync_tracking(&mut self, enabled: bool) {
        self.desync_tracking = enabled;
        if !enabled {
            self.fast_hashes.clear();
        }
    }

    /// Returns whether per-tick fast state fingerprint tracking is currently enabled.
    pub fn desync_tracking(&self) -> bool {
        self.desync_tracking
    }

    /// Returns the recorded 32-byte Merkle-chunk state fingerprint at `tick` (after tick
    /// `tick - 1` completed, i.e. when `engine.tick() == tick`) if desync tracking is
    /// enabled and `tick` is within the bounded rollback window.
    pub fn fast_state_hash_at(&self, tick: u64) -> Option<[u8; 32]> {
        self.fast_hashes.get(&tick).copied()
    }

    /// Checks a remote peer's 32-byte Merkle-chunk state fingerprint for `tick` against
    /// the locally recorded fingerprint.
    ///
    /// Returns:
    /// - `Some(false)` when local and remote states match identically at `tick`.
    /// - `Some(true)` when a desync is detected at `tick`.
    /// - `None` when `tick` was not recorded or has been pruned outside the rollback window.
    pub fn verify_desync_at(&self, tick: u64, peer_fast_hash: &[u8; 32]) -> Option<bool> {
        self.fast_hashes
            .get(&tick)
            .map(|local| local != peer_fast_hash)
    }

    /// Returns the highest simulated tick (`< current_tick`) for which every remote peer
    /// has a confirmed input frame, or `None` if no tick is fully confirmed yet.
    pub fn confirmed_tick(&self) -> Option<u64> {
        let current = self.current_tick();
        if current == 0 {
            return None;
        }
        if self.remote_peers.is_empty() {
            return Some(current - 1);
        }
        self.local_inputs.keys().rev().copied().find(|&tick| {
            tick < current
                && self.remote_peers.iter().all(|peer| {
                    self.remote_confirmed
                        .get(peer)
                        .is_some_and(|frames| frames.contains_key(&tick))
                })
        })
    }

    /// Saves a fast typed in-memory pre-tick snapshot, predicts missing remote inputs,
    /// steps the simulation by one tick, and returns the new tick.
    pub fn advance_predicted(&mut self, local_actions: Actions) -> Result<u64, String> {
        registered_actions(&self.simulation, &local_actions)?;
        let tick = self.simulation.engine().tick();
        let snapshot = self.simulation.engine().fast_snapshot()?;

        let mut peers = BTreeMap::new();
        peers.insert(self.local_peer.clone(), local_actions.clone());
        let mut predicted_for_tick = Vec::with_capacity(self.remote_peers.len());
        for peer in &self.remote_peers {
            let input = self.predict_remote_input(peer, tick);
            predicted_for_tick.push((peer.clone(), input.clone()));
            peers.insert(peer.clone(), input);
        }

        step_inputs(&mut self.simulation, NetworkInputs { tick, peers })?;

        let new_tick = self.simulation.engine().tick();
        if self.desync_tracking {
            let fast_hash = self.simulation.engine().fast_state_hash()?;
            self.fast_hashes.insert(new_tick, fast_hash);
        }

        self.snapshots.push(snapshot);
        self.local_inputs.insert(tick, local_actions);
        for (peer, input) in predicted_for_tick {
            self.remote_predicted
                .entry(peer)
                .or_default()
                .insert(tick, input);
        }
        self.prune_old_history();
        Ok(new_tick)
    }

    /// Applies one confirmed remote input frame for `(peer, tick)`.
    ///
    /// - If `tick >= current_tick`, records it for future ticks with zero rollback.
    /// - If `tick < current_tick` and it matches what was predicted, confirms with zero rollback.
    /// - If `tick < current_tick` and it diverges from the predicted input, atomically restores
    ///   the saved checkpoint at `tick` and resimulates forward to `current_tick`.
    pub fn receive_remote_input(
        &mut self,
        peer: &str,
        tick: u64,
        actions: Actions,
    ) -> Result<RollbackReport, String> {
        self.receive_remote_batch(peer, &[(tick, actions)])
    }

    /// Applies a batch of confirmed remote input frames for `peer` (e.g., an unreliable UDP
    /// input datagram plus redundant recent-input history), performing at most one rollback
    /// from the earliest mispredicted tick in the batch.
    pub fn receive_remote_batch(
        &mut self,
        peer: &str,
        entries: &[(u64, Actions)],
    ) -> Result<RollbackReport, String> {
        if !self.remote_peers.contains(peer) {
            return Err(format!("Unknown remote rollback peer {peer}"));
        }
        if entries.is_empty() {
            return Ok(RollbackReport::default());
        }

        // Order by tick using indices so we borrow `Actions` during validation and
        // avoid cloning duplicate or rejected entries.
        let mut order: Vec<usize> = (0..entries.len()).collect();
        if entries.len() > 1 && !entries.windows(2).all(|w| w[0].0 <= w[1].0) {
            order.sort_by_key(|&idx| entries[idx].0);
        }
        {
            let confirmed_for_peer = self.remote_confirmed.get(peer);
            for &idx in &order {
                let (tick, actions) = &entries[idx];
                registered_actions(&self.simulation, actions)?;
                if let Some(existing) = confirmed_for_peer.and_then(|frames| frames.get(tick))
                    && !actions_bit_equal(existing, actions)
                {
                    return Err(format!(
                        "Conflicting confirmed input for peer {peer} at tick {tick}"
                    ));
                }
            }
        }

        let current_tick = self.simulation.engine().tick();
        let mut earliest_misprediction: Option<u64> = None;
        let mut mispredictions = 0u64;

        for idx in order {
            let (tick, actions) = &entries[idx];
            let tick = *tick;
            if self
                .remote_confirmed
                .get(peer)
                .is_some_and(|frames| frames.contains_key(&tick))
            {
                // Idempotent duplicate delivery.
                continue;
            }
            if tick < current_tick {
                let Some(predicted) = self
                    .remote_predicted
                    .get(peer)
                    .and_then(|frames| frames.get(&tick))
                else {
                    return Err(format!(
                        "Remote input for peer {peer} at tick {tick} is outside rollback window (current_tick={current_tick}, max_rollback_ticks={})",
                        self.max_rollback_ticks
                    ));
                };
                if !actions_bit_equal(predicted, actions) {
                    mispredictions += 1;
                    earliest_misprediction =
                        Some(earliest_misprediction.map_or(tick, |prev| prev.min(tick)));
                }
            }
            let should_update_last = self
                .last_confirmed_by_peer
                .get(peer)
                .is_none_or(|(last_tick, _)| tick >= *last_tick);
            if let Some(frames) = self.remote_confirmed.get_mut(peer) {
                frames.insert(tick, actions.clone());
            } else {
                let mut frames = BTreeMap::new();
                frames.insert(tick, actions.clone());
                self.remote_confirmed.insert(peer.to_owned(), frames);
            }
            if should_update_last {
                if let Some(slot) = self.last_confirmed_by_peer.get_mut(peer) {
                    *slot = (tick, actions.clone());
                } else {
                    self.last_confirmed_by_peer
                        .insert(peer.to_owned(), (tick, actions.clone()));
                }
            }
        }

        let Some(from_tick) = earliest_misprediction else {
            return Ok(RollbackReport::default());
        };

        if self.snapshots.get(from_tick).is_none() {
            return Err(format!(
                "Missing rollback checkpoint for tick {from_tick} (current_tick={current_tick})"
            ));
        }

        // Capture a fast in-memory guard snapshot so any resimulation failure leaves
        // `self.simulation` atomically restored to its exact pre-rollback state.
        let rollback_guard = self.simulation.engine().fast_snapshot()?;
        if let Err(error) = self
            .snapshots
            .restore_tick(self.simulation.engine_mut(), from_tick)
        {
            let _ = self.simulation.engine_mut().fast_restore(&rollback_guard);
            return Err(error);
        }

        let mut rebuilt_snapshots =
            Vec::with_capacity((current_tick - from_tick).saturating_sub(1) as usize);
        let mut rebuilt_predicted =
            Vec::with_capacity(((current_tick - from_tick) as usize) * self.remote_peers.len());
        let mut rebuilt_fast_hashes = if self.desync_tracking {
            Vec::with_capacity((current_tick - from_tick) as usize)
        } else {
            Vec::new()
        };

        for t in from_tick..current_tick {
            // `self.snapshots.get(from_tick)` already holds the exact pre-tick snapshot for `from_tick`.
            if t > from_tick {
                match self.simulation.engine().fast_snapshot() {
                    Ok(snap) => rebuilt_snapshots.push(snap),
                    Err(error) => {
                        let _ = self.simulation.engine_mut().fast_restore(&rollback_guard);
                        return Err(error);
                    }
                }
            }

            let local_act = self.local_inputs.get(&t).cloned().unwrap_or_default();
            let mut peers = BTreeMap::new();
            peers.insert(self.local_peer.clone(), local_act);
            for remote in &self.remote_peers {
                let predicted_input = self.predict_remote_input(remote, t);
                rebuilt_predicted.push((remote.clone(), t, predicted_input.clone()));
                peers.insert(remote.clone(), predicted_input);
            }
            if let Err(error) = step_inputs(&mut self.simulation, NetworkInputs { tick: t, peers })
            {
                let _ = self.simulation.engine_mut().fast_restore(&rollback_guard);
                return Err(error);
            }
            if self.desync_tracking {
                match self.simulation.engine().fast_state_hash() {
                    Ok(hash) => rebuilt_fast_hashes.push((t + 1, hash)),
                    Err(error) => {
                        let _ = self.simulation.engine_mut().fast_restore(&rollback_guard);
                        return Err(error);
                    }
                }
            }
        }

        // Commit rebuilt fast snapshots and predicted inputs after full deterministic resimulation succeeds.
        self.snapshots.truncate_after(from_tick);
        for snap in rebuilt_snapshots {
            self.snapshots.push(snap);
        }
        for (remote, t, predicted_input) in rebuilt_predicted {
            self.remote_predicted
                .entry(remote)
                .or_default()
                .insert(t, predicted_input);
        }
        if self.desync_tracking {
            self.fast_hashes.retain(|&tick, _| tick <= from_tick);
            for (tick, hash) in rebuilt_fast_hashes {
                self.fast_hashes.insert(tick, hash);
            }
        }
        self.prune_old_history();

        let resimulated_ticks = current_tick - from_tick;
        self.total_rollbacks += 1;
        self.total_mispredictions += mispredictions;
        Ok(RollbackReport {
            rolled_back: true,
            from_tick: Some(from_tick),
            resimulated_ticks,
            mispredictions,
        })
    }

    fn predict_remote_input(&self, peer: &str, tick: u64) -> Actions {
        if let Some(frames) = self.remote_confirmed.get(peer) {
            if let Some(confirmed) = frames.get(&tick) {
                return confirmed.clone();
            }
            // Causal repeat-last-confirmed: pick the newest confirmed input at `t <= tick`.
            if let Some((_, actions)) = frames.range(..=tick).next_back() {
                return actions.clone();
            }
        }
        if let Some((last_tick, actions)) = self.last_confirmed_by_peer.get(peer)
            && *last_tick <= tick
        {
            return actions.clone();
        }
        Actions::new()
    }

    fn prune_old_history(&mut self) {
        let current = self.simulation.engine().tick();
        let min_keep = current.saturating_sub(self.max_rollback_ticks as u64);
        self.snapshots.retain_since(min_keep);
        self.fast_hashes.retain(|&tick, _| tick >= min_keep);
        self.local_inputs.retain(|&tick, _| tick >= min_keep);
        for frames in self.remote_predicted.values_mut() {
            frames.retain(|&tick, _| tick >= min_keep);
        }
        // Keep a small lookback margin for causal repeat-last-confirmed lookups while bounding memory.
        let confirmed_keep = min_keep.saturating_sub(1);
        for frames in self.remote_confirmed.values_mut() {
            frames.retain(|&tick, _| tick >= confirmed_keep);
        }
    }
}

fn actions_bit_equal(a: &Actions, b: &Actions) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|((ka, va), (kb, vb))| ka == kb && va.to_bits() == vb.to_bits())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{NETWORK_OWNER, NetworkOwner, NetworkPlugin, owned_action};
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};
    use serde_json::json;

    const ALICE_ID: &str = "e7900000-0000-4000-8000-000000000001";
    const BOB_ID: &str = "e7900000-0000-4000-8000-000000000002";

    fn fixture_scene() -> engine_model::Scene {
        serde_json::from_value(json!({
            "schema_version": 1,
            "id": "e7900000-0000-4000-8000-000000000000",
            "label": "Rollback convergence fixture",
            "entities": {
                ALICE_ID: {
                    "label": "Alice",
                    "components": {
                        "engine.transform3d@1": Transform::default(),
                        NETWORK_OWNER: { "peer": "alice" }
                    }
                },
                BOB_ID: {
                    "label": "Bob",
                    "components": {
                        "engine.transform3d@1": Transform {
                            translation: [0.0, 2.0, 0.0],
                            ..Default::default()
                        },
                        NETWORK_OWNER: { "peer": "bob" }
                    }
                }
            }
        }))
        .unwrap()
    }

    fn fixture_simulation() -> Simulation {
        let mut b = EngineBuilder::new();
        b.set_application_identity(&engine_core::canonical_hash(&"rollback-fixture-v1").unwrap())
            .unwrap();
        b.add_plugin(NetworkPlugin).unwrap();
        b.register_action("move_x", "Horizontal motion", -1.0, 1.0)
            .unwrap();
        b.add_system(
            SystemDescriptor::new("fixture.rollback_motion")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |w, c| {
                for id in w.query::<NetworkOwner>() {
                    let dx = owned_action(w, &id, "move_x");
                    let t = w
                        .get_mut::<Transform>(&id)
                        .ok_or("Missing rollback fixture transform")?;
                    t.translation[0] += dx * c.dt * 4.0;
                }
                Ok(())
            },
        )
        .unwrap();
        Simulation::from_builder(b, fixture_scene(), 42).unwrap()
    }

    fn move_x(v: f32) -> Actions {
        BTreeMap::from([("move_x".into(), v)])
    }

    #[test]
    fn rollback_session_confirms_matching_prediction_without_rollback_and_resimulates_on_divergence()
     {
        let mut alice =
            RollbackSession::new(fixture_simulation(), "alice".into(), vec!["bob".into()], 16)
                .unwrap();

        // Advance 4 ticks locally while Bob's inputs have not arrived yet (predicted empty).
        for _ in 0..4 {
            alice.advance_predicted(move_x(1.0)).unwrap();
        }
        assert_eq!(alice.current_tick(), 4);

        // Tick 0 arrives matching prediction (empty Actions) -> zero rollback!
        let r0 = alice
            .receive_remote_input("bob", 0, Actions::new())
            .unwrap();
        assert!(!r0.rolled_back);
        assert_eq!(r0.resimulated_ticks, 0);
        assert_eq!(alice.total_rollbacks(), 0);

        // Tick 1 arrives with divergent Bob input (-1.0) -> rollback from tick 1 and resimulate 3 ticks!
        let r1 = alice.receive_remote_input("bob", 1, move_x(-1.0)).unwrap();
        assert!(r1.rolled_back);
        assert_eq!(r1.from_tick, Some(1));
        assert_eq!(r1.resimulated_ticks, 3);
        assert_eq!(r1.mispredictions, 1);
        assert_eq!(alice.total_rollbacks(), 1);

        // Now ticks 2 & 3 were re-predicted as repeat-last-confirmed (-1.0).
        // When Bob confirms -1.0 for ticks 2 & 3, ZERO additional rollbacks occur!
        let r2 = alice.receive_remote_input("bob", 2, move_x(-1.0)).unwrap();
        let r3 = alice.receive_remote_input("bob", 3, move_x(-1.0)).unwrap();
        assert!(!r2.rolled_back);
        assert!(!r3.rolled_back);
        assert_eq!(alice.total_rollbacks(), 1);
        assert_eq!(alice.confirmed_tick(), Some(3));

        // Compare bit-exact state against a ground-truth lockstep simulation.
        let mut truth = fixture_simulation();
        for t in 0..4u64 {
            let bob_act = if t == 0 { Actions::new() } else { move_x(-1.0) };
            step_inputs(
                &mut truth,
                NetworkInputs {
                    tick: t,
                    peers: BTreeMap::from([("alice".into(), move_x(1.0)), ("bob".into(), bob_act)]),
                },
            )
            .unwrap();
        }
        assert_eq!(
            alice.state_hash().unwrap(),
            truth.try_checkpoint().unwrap().checksum
        );
        assert_eq!(
            alice.simulation().try_checkpoint().unwrap(),
            truth.try_checkpoint().unwrap()
        );
    }

    #[test]
    fn rollback_session_checks_an_offline_simulation_and_runs_full() {
        use engine_core::{InputState, ValidationPolicy};
        let offline = || {
            let mut b = EngineBuilder::new();
            b.add_plugin(NetworkPlugin).unwrap();
            b.add_restore_validator(|world| {
                if world.tick() == 1 {
                    return Err("invalid offline world".into());
                }
                Ok(())
            });
            let mut sim = Simulation::from_builder(b, fixture_scene(), 42).unwrap();
            sim.engine_mut()
                .set_validation_policy(ValidationPolicy::Periodic { every: 300 })
                .unwrap();
            sim
        };
        let connect = |sim| RollbackSession::new(sim, "alice".into(), vec!["bob".into()], 4);
        let session = connect(offline()).unwrap();
        assert_eq!(
            session.simulation().engine().validation_policy(),
            ValidationPolicy::Full
        );
        // A partial step leaves the broken world unnoticed until it is handed over.
        let mut broken = offline();
        broken.engine_mut().step(InputState::default()).unwrap();
        let error = connect(broken).err().unwrap();
        assert!(error.contains("invalid offline world"), "{error}");
    }

    #[test]
    fn rollback_session_rejects_window_overflow_and_invalid_bounds() {
        assert!(
            RollbackSession::new(fixture_simulation(), "alice".into(), vec!["bob".into()], 0)
                .is_err()
        );
        assert!(
            RollbackSession::new(
                fixture_simulation(),
                "alice".into(),
                vec!["bob".into()],
                MAX_ROLLBACK_TICKS + 1,
            )
            .is_err()
        );

        let mut alice =
            RollbackSession::new(fixture_simulation(), "alice".into(), vec!["bob".into()], 4)
                .unwrap();
        for _ in 0..10 {
            alice.advance_predicted(move_x(0.5)).unwrap();
        }
        // Tick 0 was pruned outside the 4-tick rollback window.
        assert!(alice.receive_remote_input("bob", 0, move_x(1.0)).is_err());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn live_two_peer_udp_rollback_converges_to_bit_exact_state_under_loss_and_reordering() {
        use crate::network::udp::{
            MAX_UDP_PACKET_BYTES, UdpChannel, UdpHeader, UdpInputDatagram, UdpInputHistoryEntry,
            decode_packet, encode_packet,
        };
        use std::net::UdpSocket;

        // Real non-blocking loopback UDP sockets for Alice and Bob.
        let alice_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let bob_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        alice_sock.set_nonblocking(true).unwrap();
        bob_sock.set_nonblocking(true).unwrap();
        let alice_addr = alice_sock.local_addr().unwrap();
        let bob_addr = bob_sock.local_addr().unwrap();

        let mut alice =
            RollbackSession::new(fixture_simulation(), "alice".into(), vec!["bob".into()], 24)
                .unwrap();
        let mut bob =
            RollbackSession::new(fixture_simulation(), "bob".into(), vec!["alice".into()], 24)
                .unwrap();

        // Scripted deterministic inputs with direction reversals so repeat-last-confirmed
        // intentionally mispredicts and triggers real rollbacks on both peers.
        let alice_script = |t: u64| -> Actions {
            if t % 7 < 3 {
                move_x(1.0)
            } else if t % 7 < 5 {
                move_x(-0.5)
            } else {
                Actions::new()
            }
        };
        let bob_script = |t: u64| -> Actions {
            if t % 6 < 2 {
                move_x(-1.0)
            } else if t % 6 < 4 {
                move_x(0.75)
            } else {
                Actions::new()
            }
        };

        let mut alice_history: Vec<UdpInputHistoryEntry> = Vec::new();
        let mut bob_history: Vec<UdpInputHistoryEntry> = Vec::new();
        // Simulated network delay/reordering queues before hitting real UDP loopback sockets:
        // (deliver_at_tick, packet_bytes)
        let mut wire_to_bob: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut wire_to_alice: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut seq_a: u16 = 0;
        let mut seq_b: u16 = 0;

        let total_ticks = 40u64;
        for tick in 0..total_ticks {
            let a_in = alice_script(tick);
            let b_in = bob_script(tick);
            alice.advance_predicted(a_in.clone()).unwrap();
            bob.advance_predicted(b_in.clone()).unwrap();

            // Bundle up to 4 recent inputs for UDP packet-loss resilience (standard fighting-game netcode).
            let a_recent: Vec<UdpInputHistoryEntry> =
                alice_history.iter().rev().take(4).cloned().collect();
            let b_recent: Vec<UdpInputHistoryEntry> =
                bob_history.iter().rev().take(4).cloned().collect();
            alice_history.push(UdpInputHistoryEntry {
                tick,
                actions: a_in.clone(),
            });
            bob_history.push(UdpInputHistoryEntry {
                tick,
                actions: b_in.clone(),
            });

            let a_payload = serde_json::to_vec(&UdpInputDatagram {
                tick,
                actions: a_in,
                recent_inputs: a_recent,
            })
            .unwrap();
            seq_a = seq_a.wrapping_add(1);
            let a_pkt = encode_packet(
                UdpHeader::new(
                    UdpChannel::UnreliableInput,
                    seq_a,
                    0,
                    0,
                    0xA11CE,
                    a_payload.len() as u16,
                ),
                &a_payload,
            )
            .unwrap();

            let b_payload = serde_json::to_vec(&UdpInputDatagram {
                tick,
                actions: b_in,
                recent_inputs: b_recent,
            })
            .unwrap();
            seq_b = seq_b.wrapping_add(1);
            let b_pkt = encode_packet(
                UdpHeader::new(
                    UdpChannel::UnreliableInput,
                    seq_b,
                    0,
                    0,
                    0xB0B00,
                    b_payload.len() as u16,
                ),
                &b_payload,
            )
            .unwrap();

            // Simulate ~20% packet loss + variable delay (1..=4 ticks, causing out-of-order arrivals).
            // Always send the final ticks cleanly so redundant history covers the tail.
            if tick >= total_ticks - 4 || tick % 5 != 1 {
                let delay = if tick % 3 == 0 { 3 } else { 1 };
                wire_to_bob.push((tick + delay, a_pkt));
            }
            if tick >= total_ticks - 4 || tick % 5 != 2 {
                let delay = if tick % 4 == 0 { 4 } else { 1 };
                wire_to_alice.push((tick + delay, b_pkt));
            }

            // Deliver due packets over real loopback UDP sockets.
            let mut keep_bob = Vec::new();
            for (due, pkt) in wire_to_bob.drain(..) {
                if due <= tick {
                    alice_sock.send_to(&pkt, bob_addr).unwrap();
                } else {
                    keep_bob.push((due, pkt));
                }
            }
            wire_to_bob = keep_bob;

            let mut keep_alice = Vec::new();
            for (due, pkt) in wire_to_alice.drain(..) {
                if due <= tick {
                    bob_sock.send_to(&pkt, alice_addr).unwrap();
                } else {
                    keep_alice.push((due, pkt));
                }
            }
            wire_to_alice = keep_alice;

            drain_udp_inputs(&bob_sock, "alice", &mut bob);
            drain_udp_inputs(&alice_sock, "bob", &mut alice);
        }

        // Flush remaining in-flight UDP packets after final tick.
        for (_, pkt) in wire_to_bob.drain(..) {
            alice_sock.send_to(&pkt, bob_addr).unwrap();
        }
        for (_, pkt) in wire_to_alice.drain(..) {
            bob_sock.send_to(&pkt, alice_addr).unwrap();
        }
        for _ in 0..10 {
            drain_udp_inputs(&bob_sock, "alice", &mut bob);
            drain_udp_inputs(&alice_sock, "bob", &mut alice);
            if alice.confirmed_tick() == Some(total_ticks - 1)
                && bob.confirmed_tick() == Some(total_ticks - 1)
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        assert!(
            alice.total_rollbacks() > 0 && bob.total_rollbacks() > 0,
            "Fault injection must trigger real rollbacks on both peers"
        );
        assert_eq!(alice.current_tick(), total_ticks);
        assert_eq!(bob.current_tick(), total_ticks);
        assert_eq!(alice.confirmed_tick(), Some(total_ticks - 1));
        assert_eq!(bob.confirmed_tick(), Some(total_ticks - 1));

        // Prove 100% bit-exact convergence against each other AND against lockstep ground truth!
        let mut ground_truth = fixture_simulation();
        for t in 0..total_ticks {
            step_inputs(
                &mut ground_truth,
                NetworkInputs {
                    tick: t,
                    peers: BTreeMap::from([
                        ("alice".into(), alice_script(t)),
                        ("bob".into(), bob_script(t)),
                    ]),
                },
            )
            .unwrap();
        }
        let truth_cp = ground_truth.try_checkpoint().unwrap();
        let alice_cp = alice.simulation().try_checkpoint().unwrap();
        let bob_cp = bob.simulation().try_checkpoint().unwrap();
        assert_eq!(alice_cp.checksum, bob_cp.checksum);
        assert_eq!(alice_cp.checksum, truth_cp.checksum);
        assert_eq!(alice_cp, bob_cp);
        assert_eq!(alice_cp, truth_cp);

        fn drain_udp_inputs(socket: &UdpSocket, remote_peer: &str, session: &mut RollbackSession) {
            let mut buf = [0u8; MAX_UDP_PACKET_BYTES];
            while let Ok((len, _)) = socket.recv_from(&mut buf) {
                let (header, payload) = decode_packet(&buf[..len]).unwrap();
                assert_eq!(header.channel, UdpChannel::UnreliableInput);
                let datagram: UdpInputDatagram = serde_json::from_slice(payload).unwrap();
                let mut batch = Vec::with_capacity(1 + datagram.recent_inputs.len());
                for hist in datagram.recent_inputs {
                    batch.push((hist.tick, hist.actions));
                }
                batch.push((datagram.tick, datagram.actions));
                session.receive_remote_batch(remote_peer, &batch).unwrap();
            }
        }
    }

    fn large_fixture_scene(entity_count: usize) -> engine_model::Scene {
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
        for idx in 2..entity_count {
            let id = format!("e7900000-0000-4000-8000-{:012x}", idx + 10);
            entities.insert(
                id,
                json!({
                    "label": format!("Actor-{idx}"),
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
            "id": "e7900000-0000-4000-8000-000000000000",
            "label": "Large rollback convergence fixture",
            "entities": entities
        }))
        .unwrap()
    }

    fn large_fixture_simulation(entity_count: usize) -> Simulation {
        let mut b = EngineBuilder::new();
        b.set_application_identity(&engine_core::canonical_hash(&"rollback-large-v1").unwrap())
            .unwrap();
        b.add_plugin(NetworkPlugin).unwrap();
        b.register_action("move_x", "Horizontal motion", -1.0, 1.0)
            .unwrap();
        b.add_system(
            SystemDescriptor::new("fixture.rollback_motion_large")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |w, c| {
                for id in w.query::<NetworkOwner>() {
                    let dx = owned_action(w, &id, "move_x");
                    let t = w
                        .get_mut::<Transform>(&id)
                        .ok_or("Missing rollback fixture transform")?;
                    t.translation[0] += dx * c.dt * 4.0;
                }
                Ok(())
            },
        )
        .unwrap();
        Simulation::from_builder(b, large_fixture_scene(entity_count), 42).unwrap()
    }

    #[test]
    fn rollback_fast_state_hash_detects_single_entity_divergence_and_preserves_canonical_receipts()
    {
        let mut alice = RollbackSession::new(
            large_fixture_simulation(128),
            "alice".into(),
            vec!["bob".into()],
            16,
        )
        .unwrap();
        let mut bob = RollbackSession::new(
            large_fixture_simulation(128),
            "bob".into(),
            vec!["alice".into()],
            16,
        )
        .unwrap();
        alice.set_desync_tracking(true);
        bob.set_desync_tracking(true);
        assert!(alice.desync_tracking());

        for tick in 0..8u64 {
            let a_in = if tick % 3 == 0 {
                move_x(1.0)
            } else {
                move_x(-0.25)
            };
            let b_in = if tick % 2 == 0 {
                move_x(-0.5)
            } else {
                move_x(0.5)
            };
            alice.advance_predicted(a_in.clone()).unwrap();
            bob.advance_predicted(b_in.clone()).unwrap();
            // Deliver with 1-tick lag so rollbacks trigger and rebuild tracked fast hashes.
            if tick >= 1 {
                let prev = tick - 1;
                let prev_a = if prev % 3 == 0 {
                    move_x(1.0)
                } else {
                    move_x(-0.25)
                };
                let prev_b = if prev % 2 == 0 {
                    move_x(-0.5)
                } else {
                    move_x(0.5)
                };
                alice.receive_remote_input("bob", prev, prev_b).unwrap();
                bob.receive_remote_input("alice", prev, prev_a).unwrap();
            }
        }
        // Confirm final tick 7 on both peers.
        alice.receive_remote_input("bob", 7, move_x(0.5)).unwrap();
        bob.receive_remote_input("alice", 7, move_x(-0.25)).unwrap();

        assert!(alice.total_rollbacks() > 0 && bob.total_rollbacks() > 0);
        let alice_fast = alice.fast_state_hash().unwrap();
        let bob_fast = bob.fast_state_hash().unwrap();
        assert_eq!(alice_fast, bob_fast);
        assert!(alice.verify_fast_state_hash(&bob_fast).unwrap());
        assert_eq!(
            alice.fast_state_hash_hex().unwrap(),
            bob.fast_state_hash_hex().unwrap()
        );
        // Every tracked tick in 1..=8 must match across peers after rollback convergence.
        for t in 1..=8u64 {
            let b_at = bob.fast_state_hash_at(t).expect("tracked bob hash");
            assert_eq!(
                alice.verify_desync_at(t, &b_at),
                Some(false),
                "peers must agree at confirmed tick {t}"
            );
        }
        // Canonical checkpoint checksum receipt remains bit-identical.
        let canonical_before = alice.state_hash().unwrap();
        assert_eq!(canonical_before, bob.state_hash().unwrap());

        // Perturb a SINGLE non-player background entity on Bob by 1e-4 -> both
        // `fast_state_hash()` and canonical `state_hash()` must detect the divergence!
        let target_id = format!("e7900000-0000-4000-8000-{:012x}", 75 + 10);
        let mutated = bob
            .simulation()
            .engine()
            .edited_candidate(|w| {
                w.get_mut::<Transform>(&target_id)
                    .ok_or("missing background actor")?
                    .translation[0] += 1e-4;
                Ok(())
            })
            .unwrap();
        *bob.simulation_mut().engine_mut() = mutated;
        let diverged_bob_fast = bob.fast_state_hash().unwrap();
        assert_ne!(alice_fast, diverged_bob_fast);
        assert!(!alice.verify_fast_state_hash(&diverged_bob_fast).unwrap());
        assert_eq!(alice.verify_desync_at(8, &diverged_bob_fast), Some(true));
        assert_ne!(canonical_before, bob.state_hash().unwrap());

        // Disabling desync tracking clears recorded history cleanly.
        alice.set_desync_tracking(false);
        assert!(!alice.desync_tracking());
        assert_eq!(alice.fast_state_hash_at(8), None);
        assert_eq!(alice.verify_desync_at(8, &bob_fast), None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "paired release benchmark: run with --release -- --ignored --nocapture"]
    fn bench_1000_entity_coop_rollback_desync_before_vs_after() {
        use std::hint::black_box;
        use std::time::Instant;

        const ENTITIES: usize = 1000;
        const TICKS: u64 = 120;

        let alice_script = |t: u64| -> Actions {
            if t % 8 < 4 {
                move_x(1.0)
            } else {
                move_x(-0.75)
            }
        };
        let bob_script = |t: u64| -> Actions { if t % 6 < 3 { move_x(-1.0) } else { move_x(0.5) } };

        // --- BEFORE: per-tick desync verification via canonical `engine.state_hash()` ---
        let mut alice_before = RollbackSession::new(
            large_fixture_simulation(ENTITIES),
            "alice".into(),
            vec!["bob".into()],
            16,
        )
        .unwrap();
        let mut bob_before = RollbackSession::new(
            large_fixture_simulation(ENTITIES),
            "bob".into(),
            vec!["alice".into()],
            16,
        )
        .unwrap();
        // Warmup initial hash cache
        let _ = alice_before.simulation().engine().state_hash().unwrap();
        let _ = bob_before.simulation().engine().state_hash().unwrap();

        let mut before_desync_checks = 0usize;
        let mut before_mismatches = 0usize;
        let t0 = Instant::now();
        for tick in 0..TICKS {
            alice_before.advance_predicted(alice_script(tick)).unwrap();
            bob_before.advance_predicted(bob_script(tick)).unwrap();
            if tick >= 2 {
                let deliver = tick - 2;
                alice_before
                    .receive_remote_input("bob", deliver, bob_script(deliver))
                    .unwrap();
                bob_before
                    .receive_remote_input("alice", deliver, alice_script(deliver))
                    .unwrap();
            }
            let ha = black_box(alice_before.simulation().engine().state_hash().unwrap());
            let hb = black_box(bob_before.simulation().engine().state_hash().unwrap());
            before_desync_checks += 1;
            if ha != hb {
                before_mismatches += 1;
            }
        }
        for tail in (TICKS - 2)..TICKS {
            alice_before
                .receive_remote_input("bob", tail, bob_script(tail))
                .unwrap();
            bob_before
                .receive_remote_input("alice", tail, alice_script(tail))
                .unwrap();
        }
        let before_final_a = alice_before.simulation().engine().state_hash().unwrap();
        let before_final_b = bob_before.simulation().engine().state_hash().unwrap();
        let before_elapsed = t0.elapsed();

        // --- AFTER: per-tick desync verification via O(dirty) Merkle `fast_state_hash()` ---
        let mut alice_after = RollbackSession::new(
            large_fixture_simulation(ENTITIES),
            "alice".into(),
            vec!["bob".into()],
            16,
        )
        .unwrap();
        let mut bob_after = RollbackSession::new(
            large_fixture_simulation(ENTITIES),
            "bob".into(),
            vec!["alice".into()],
            16,
        )
        .unwrap();
        let _ = alice_after.fast_state_hash().unwrap();
        let _ = bob_after.fast_state_hash().unwrap();

        let mut after_desync_checks = 0usize;
        let mut after_mismatches = 0usize;
        let t1 = Instant::now();
        for tick in 0..TICKS {
            alice_after.advance_predicted(alice_script(tick)).unwrap();
            bob_after.advance_predicted(bob_script(tick)).unwrap();
            if tick >= 2 {
                let deliver = tick - 2;
                alice_after
                    .receive_remote_input("bob", deliver, bob_script(deliver))
                    .unwrap();
                bob_after
                    .receive_remote_input("alice", deliver, alice_script(deliver))
                    .unwrap();
            }
            let ha = black_box(alice_after.fast_state_hash().unwrap());
            let hb = black_box(bob_after.fast_state_hash().unwrap());
            after_desync_checks += 1;
            if ha != hb {
                after_mismatches += 1;
            }
        }
        for tail in (TICKS - 2)..TICKS {
            alice_after
                .receive_remote_input("bob", tail, bob_script(tail))
                .unwrap();
            bob_after
                .receive_remote_input("alice", tail, alice_script(tail))
                .unwrap();
        }
        let after_final_fast_a = alice_after.fast_state_hash().unwrap();
        let after_final_fast_b = bob_after.fast_state_hash().unwrap();
        let after_elapsed = t1.elapsed();

        let after_final_canonical_a = alice_after.simulation().engine().state_hash().unwrap();
        let after_final_canonical_b = bob_after.simulation().engine().state_hash().unwrap();

        assert_eq!(before_desync_checks, after_desync_checks);
        assert_eq!(
            before_mismatches, after_mismatches,
            "fast_state_hash and state_hash must report identical transient divergence counts"
        );
        assert_eq!(before_final_a, before_final_b);
        assert_eq!(after_final_fast_a, after_final_fast_b);
        assert_eq!(after_final_canonical_a, before_final_a);
        assert_eq!(after_final_canonical_b, before_final_b);
        assert_eq!(
            alice_before.state_hash().unwrap(),
            alice_after.state_hash().unwrap()
        );
        assert!(alice_after.total_rollbacks() > 0 && bob_after.total_rollbacks() > 0);

        let before_ms = before_elapsed.as_secs_f64() * 1_000.0;
        let after_ms = after_elapsed.as_secs_f64() * 1_000.0;
        let speedup = before_ms / after_ms.max(1e-9);
        println!(
            "[BENCH COOP ROLLBACK: {ENTITIES} entities x {TICKS} ticks ({} rollbacks/peer)] BEFORE (state_hash): {before_ms:.2} ms | AFTER (fast_state_hash): {after_ms:.2} ms | Speedup: {speedup:.2}x | Mismatches: {before_mismatches}=={after_mismatches} | Canonical final hash: {after_final_canonical_a}",
            alice_after.total_rollbacks()
        );
    }
}
