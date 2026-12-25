//! True overlapped background simulation worker built on [`PipelinedFrameChannel`].
//!
//! Moves fixed-tick simulation stepping and read-only frame extraction onto a dedicated
//! `"kiln-sim-worker"` OS thread so the main/render thread can encode and submit frame `N`
//! while the simulation thread concurrently steps and extracts frame `N+1`.
//!
//! Strictly 100% safe Rust (`zero unsafe`): coordinates via `std::sync::mpsc` FIFO command
//! channels, atomics, and [`PipelinedFrameChannel`]'s bounded latest-wins snapshot pool.
//! Determinism is preserved because every command (`send_input`, `step_ticks`, `set_paused`,
//! `query_state_hash`, `shutdown`) executes in exact FIFO order on the single thread owning
//! `engine_core::Engine`.

use crate::Result;
use crate::native::pipelined_frame::{ExtractedFrameBuffer, PipelinedFrameChannel};
use engine_core::{Engine, InputState};
use engine_features::ParticleExtractionScratch;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

/// OS thread name assigned to the background simulation worker.
pub const ASYNC_SIM_WORKER_THREAD_NAME: &str = "kiln-sim-worker";

/// Default slot count for [`AsyncSimDriver`]'s internal [`PipelinedFrameChannel`].
///
/// Three slots (within [`crate::native::pipelined_frame::MAX_BUFFER_SLOTS`]) allow one
/// snapshot to be held by the render thread, one latest snapshot to wait in the pending
/// slot, and one recycled slot to remain immediately writable by the simulation thread
/// without ever blocking or allocating in steady state.
pub const DEFAULT_ASYNC_SIM_BUFFER_SLOTS: usize = 3;

/// Telemetry counters exposed by [`AsyncSimDriver::stats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct AsyncSimStats {
    pub ticks_stepped: u64,
    pub frames_published: u64,
    pub frames_consumed: u64,
    pub dropped_stale_frames: u64,
    pub buffer_reuses: u64,
    pub running: bool,
}

enum SimCommand {
    SetInput(InputState),
    StepTicks { count: u32, input: InputState },
    StepLatest { count: u32 },
    SetPaused(bool),
    QueryStateHash(mpsc::SyncSender<Result<String>>),
    QueryTick(mpsc::SyncSender<u64>),
    Shutdown(mpsc::SyncSender<Engine>),
}

struct SharedState {
    ticks_stepped: AtomicU64,
    running: AtomicBool,
    paused: AtomicBool,
    last_error: Mutex<Option<String>>,
}

impl SharedState {
    fn new() -> Self {
        Self {
            ticks_stepped: AtomicU64::new(0),
            running: AtomicBool::new(true),
            paused: AtomicBool::new(false),
            last_error: Mutex::new(None),
        }
    }

    fn record_error(&self, error: String) {
        let mut guard = self
            .last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(error);
    }

    fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// Ensures `running` transitions to `false` even if the worker exits unexpectedly.
struct RunningGuard(Arc<SharedState>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::Release);
    }
}

/// Owns a dedicated background simulation thread (`"kiln-sim-worker"`) publishing
/// read-only [`ExtractedFrameBuffer`] snapshots over [`PipelinedFrameChannel`].
pub struct AsyncSimDriver {
    cmd_tx: Option<mpsc::Sender<SimCommand>>,
    channel: PipelinedFrameChannel,
    shared: Arc<SharedState>,
    worker: Option<JoinHandle<()>>,
}

impl AsyncSimDriver {
    /// Spawn a background `"kiln-sim-worker"` thread owning `engine`, backed by a
    /// triple-buffered [`PipelinedFrameChannel`] for non-blocking overlapped extraction.
    pub fn new(engine: Engine) -> Result<Self> {
        let channel = PipelinedFrameChannel::with_options(DEFAULT_ASYNC_SIM_BUFFER_SLOTS, true);
        Self::with_channel(engine, channel)
    }

    /// Spawn a background `"kiln-sim-worker"` thread with pre-allocated per-slot buffer
    /// capacities to eliminate initial growth reallocations.
    pub fn with_capacity(
        engine: Engine,
        entity_capacity: usize,
        particle_capacity: usize,
        trail_capacity: usize,
    ) -> Result<Self> {
        let channel = PipelinedFrameChannel::with_capacity(
            DEFAULT_ASYNC_SIM_BUFFER_SLOTS,
            entity_capacity,
            particle_capacity,
            trail_capacity,
            true,
        );
        Self::with_channel(engine, channel)
    }

    /// Spawn a background `"kiln-sim-worker"` thread publishing into a caller-supplied
    /// [`PipelinedFrameChannel`].
    pub fn with_channel(engine: Engine, channel: PipelinedFrameChannel) -> Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<SimCommand>();
        let shared = Arc::new(SharedState::new());
        let worker_shared = Arc::clone(&shared);
        let worker_channel = channel.clone();

        let worker = thread::Builder::new()
            .name(ASYNC_SIM_WORKER_THREAD_NAME.to_owned())
            .spawn(move || {
                run_sim_worker(engine, cmd_rx, worker_channel, worker_shared);
            })
            .map_err(|error| {
                shared.running.store(false, Ordering::Release);
                format!("Failed to spawn {ASYNC_SIM_WORKER_THREAD_NAME} thread: {error}")
            })?;

        Ok(Self {
            cmd_tx: Some(cmd_tx),
            channel,
            shared,
            worker: Some(worker),
        })
    }

    /// Queue an updated [`InputState`] for the background simulation worker without
    /// stepping a tick.
    pub fn send_input(&self, input: InputState) {
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(SimCommand::SetInput(input));
        }
    }

    /// Queue `count` fixed-step simulation ticks using `input`, followed immediately by
    /// read-only frame extraction and publication into [`PipelinedFrameChannel`].
    ///
    /// Ignored while paused or when `count == 0`.
    pub fn step_ticks(&self, count: u32, input: InputState) {
        if count == 0 {
            return;
        }
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(SimCommand::StepTicks { count, input });
        }
    }

    /// Queue `count` fixed-step simulation ticks using the most recent [`InputState`]
    /// latched via [`Self::send_input`] or [`Self::step_ticks`].
    ///
    /// Ignored while paused or when `count == 0`.
    pub fn step_latest(&self, count: u32) {
        if count == 0 {
            return;
        }
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(SimCommand::StepLatest { count });
        }
    }

    /// Pause or resume tick stepping on the simulation worker in FIFO command order.
    pub fn set_paused(&self, paused: bool) {
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(SimCommand::SetPaused(paused));
        }
    }

    /// Return the most recently observed paused state on the worker.
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    /// Synchronize with all previously queued commands and return the engine's canonical
    /// deterministic `state_hash`.
    pub fn query_state_hash(&self) -> Result<String> {
        let tx = self
            .cmd_tx
            .as_ref()
            .ok_or_else(|| "Async simulation worker is already shut down".to_owned())?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(SimCommand::QueryStateHash(reply_tx))
            .map_err(|_| "Async simulation worker command channel disconnected".to_owned())?;
        reply_rx.recv().map_err(|_| {
            "Async simulation worker exited before replying to state_hash".to_owned()
        })?
    }

    /// Synchronize with all previously queued commands and return the engine's current tick.
    pub fn query_tick(&self) -> Result<u64> {
        let tx = self
            .cmd_tx
            .as_ref()
            .ok_or_else(|| "Async simulation worker is already shut down".to_owned())?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(SimCommand::QueryTick(reply_tx))
            .map_err(|_| "Async simulation worker command channel disconnected".to_owned())?;
        reply_rx
            .recv()
            .map_err(|_| "Async simulation worker exited before replying to tick query".to_owned())
    }

    /// Non-blocking take of the newest extracted frame snapshot from the render side.
    pub fn try_take_frame(&self) -> Option<ExtractedFrameBuffer> {
        self.channel.try_take()
    }

    /// Blocking take of the next extracted frame snapshot (returns `None` after channel close).
    pub fn take_frame(&self) -> Option<ExtractedFrameBuffer> {
        self.channel.take()
    }

    /// Return a consumed [`ExtractedFrameBuffer`] to the pool preserving its `Vec`
    /// capacities for zero-allocation steady-state reuse.
    pub fn recycle_frame(&self, buf: ExtractedFrameBuffer) {
        self.channel.recycle(buf);
    }

    /// Borrow the underlying [`PipelinedFrameChannel`].
    pub fn channel(&self) -> &PipelinedFrameChannel {
        &self.channel
    }

    /// Snapshot current simulation and frame-channel telemetry without blocking the worker.
    pub fn stats(&self) -> AsyncSimStats {
        let frame_stats = self.channel.stats();
        AsyncSimStats {
            ticks_stepped: self.shared.ticks_stepped.load(Ordering::Acquire),
            frames_published: frame_stats.published_frames,
            frames_consumed: frame_stats.consumed_frames,
            dropped_stale_frames: frame_stats.dropped_stale_frames,
            buffer_reuses: frame_stats.buffer_reuses,
            running: self.shared.running.load(Ordering::Acquire),
        }
    }

    /// Return the last non-fatal simulation or extraction error recorded by the worker, if any.
    pub fn last_error(&self) -> Option<String> {
        self.shared.last_error()
    }

    /// Cleanly flush queued commands, stop and join `"kiln-sim-worker"`, close the frame
    /// channel, and return ownership of the live [`Engine`] with zero deadlocks.
    pub fn shutdown(mut self) -> Result<Engine> {
        let tx = self
            .cmd_tx
            .take()
            .ok_or_else(|| "Async simulation worker is already shut down".to_owned())?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let send_err = tx.send(SimCommand::Shutdown(reply_tx)).err();
        drop(tx);

        let engine_result = if send_err.is_some() {
            Err("Async simulation worker exited before shutdown command".to_owned())
        } else {
            reply_rx
                .recv()
                .map_err(|_| "Async simulation worker exited without returning Engine".to_owned())
        };

        self.channel.close();

        let join_result = if let Some(handle) = self.worker.take() {
            handle
                .join()
                .map_err(|_| "Async simulation worker thread panicked".to_owned())
        } else {
            Ok(())
        };

        join_result?;
        engine_result
    }
}

impl Drop for AsyncSimDriver {
    fn drop(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let (reply_tx, _reply_rx) = mpsc::sync_channel(1);
            let _ = tx.send(SimCommand::Shutdown(reply_tx));
            drop(tx);
        }
        self.channel.close();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn run_sim_worker(
    mut engine: Engine,
    cmd_rx: mpsc::Receiver<SimCommand>,
    channel: PipelinedFrameChannel,
    shared: Arc<SharedState>,
) {
    let _running_guard = RunningGuard(Arc::clone(&shared));
    let mut paused = false;
    let mut latest_input = InputState::default();
    let mut particle_scratch = ParticleExtractionScratch::default();

    while let Ok(command) = cmd_rx.recv() {
        match command {
            SimCommand::SetInput(input) => {
                latest_input = input;
            }
            SimCommand::StepTicks { count, input } => {
                latest_input = input;
                if paused || count == 0 {
                    continue;
                }
                step_and_publish(
                    &mut engine,
                    count,
                    &latest_input,
                    &channel,
                    &mut particle_scratch,
                    &shared,
                );
            }
            SimCommand::StepLatest { count } => {
                if paused || count == 0 {
                    continue;
                }
                step_and_publish(
                    &mut engine,
                    count,
                    &latest_input,
                    &channel,
                    &mut particle_scratch,
                    &shared,
                );
            }
            SimCommand::SetPaused(next_paused) => {
                paused = next_paused;
                shared.paused.store(paused, Ordering::Release);
            }
            SimCommand::QueryStateHash(reply_tx) => {
                let _ = reply_tx.send(engine.state_hash());
            }
            SimCommand::QueryTick(reply_tx) => {
                let _ = reply_tx.send(engine.tick());
            }
            SimCommand::Shutdown(reply_tx) => {
                let _ = reply_tx.send(engine);
                return;
            }
        }
    }
}

fn step_and_publish(
    engine: &mut Engine,
    count: u32,
    input: &InputState,
    channel: &PipelinedFrameChannel,
    particle_scratch: &mut ParticleExtractionScratch,
    shared: &SharedState,
) {
    let mut stepped = 0u64;
    for _ in 0..count {
        match engine.step(input.clone()) {
            Ok(()) => {
                stepped = stepped.saturating_add(1);
            }
            Err(error) => {
                shared.record_error(error);
                break;
            }
        }
    }
    if stepped == 0 {
        return;
    }
    shared.ticks_stepped.fetch_add(stepped, Ordering::AcqRel);

    // Non-blocking acquire avoids ever deadlocking with the render thread if a caller
    // temporarily holds all slots of a smaller custom channel while issuing a sync query
    // or shutdown. With the default 3-slot channel and a single-frame render consumer,
    // a recycled write buffer is always immediately available.
    let Some(mut buf) = channel.try_acquire_write() else {
        return;
    };

    let tick = engine.tick().saturating_sub(1);
    let alpha = if engine.tick() == 0 { 0.0 } else { 1.0 };
    let presentation_time = (engine.tick() % 60_000_000) as f32 / engine_core::TICK_HZ as f32;

    match buf.extract_from_world(
        engine.presentation_ref(),
        engine.world(),
        particle_scratch,
        tick,
        alpha,
        presentation_time,
        0,
    ) {
        Ok(()) => {
            buf.sprite_batches = engine.sprite_batches().cloned().map(Arc::new);
            let _ = channel.publish(buf);
        }
        Err(error) => {
            shared.record_error(error);
            channel.recycle(buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};
    use serde_json::json;
    use std::time::{Duration, Instant};

    const MOVER_ID: &str = "00000000-0000-4000-8000-000000000101";
    const EMITTER_ID: &str = "00000000-0000-4000-8000-000000000102";
    const TRAIL_ID: &str = "00000000-0000-4000-8000-000000000103";

    fn build_test_engine(with_vfx: bool) -> Engine {
        let mut builder = EngineBuilder::new();
        builder
            .add_plugin(engine_features::FeaturesPlugin)
            .expect("register FeaturesPlugin");
        builder
            .register_action("move_x", "Horizontal move", -1.0, 1.0)
            .expect("register move_x");
        builder
            .register_action("move_y", "Vertical move", -1.0, 1.0)
            .expect("register move_y");
        builder
            .register_action("boost", "Boost toggle", 0.0, 1.0)
            .expect("register boost");
        builder
            .register_action("jump", "Jump trigger", 0.0, 1.0)
            .expect("register jump");

        builder
            .add_system(
                SystemDescriptor::new("test.async_sim_motion").writes(engine_model::TRANSFORM),
                |world, ctx| {
                    let dx = ctx.input.actions.get("move_x").copied().unwrap_or(0.0);
                    let dy = ctx.input.actions.get("move_y").copied().unwrap_or(0.0);
                    let boost = if ctx.input.actions.get("boost").copied().unwrap_or(0.0) > 0.5 {
                        2.0
                    } else {
                        1.0
                    };
                    if let Some(t) = world.get_mut::<Transform>(MOVER_ID) {
                        t.translation[0] += dx * 0.125 * boost;
                        t.translation[1] += dy * 0.0625 * boost;
                        t.translation[2] += 0.015625;
                    }
                    if let Some(t) = world.get_mut::<Transform>(TRAIL_ID) {
                        t.translation[0] += 0.125;
                    }
                    Ok(())
                },
            )
            .expect("register motion system");

        let mut entities = serde_json::Map::new();
        entities.insert(
            MOVER_ID.to_owned(),
            json!({
                "label": "Mover",
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 1.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            }),
        );
        if with_vfx {
            entities.insert(
                EMITTER_ID.to_owned(),
                json!({
                    "label": "Sparks",
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [1.0, 2.0, 3.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.particle_emitter@1": {
                            "capacity": 32,
                            "seed": 77,
                            "autoplay": true,
                            "rate_per_second": 60,
                            "lifetime_ticks": [30, 60]
                        }
                    }
                }),
            );
            entities.insert(
                TRAIL_ID.to_owned(),
                json!({
                    "label": "Ribbon",
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 1.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.trail_emitter@1": {
                            "capacity": 16,
                            "autoplay": true,
                            "lifetime_ticks": 60,
                            "min_distance": 0.01
                        }
                    }
                }),
            );
        }

        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "a3000000-0000-4000-8000-000000000000",
            "label": "Async Sim Test Scene",
            "entities": entities,
        }))
        .expect("valid test scene");

        builder.build(scene, 1337).expect("build test engine")
    }

    fn varied_input(tick: u32) -> InputState {
        let mut input = InputState::default();
        let move_x = match tick % 5 {
            0 => 1.0,
            1 => -0.5,
            2 => 0.25,
            3 => 0.0,
            _ => -1.0,
        };
        let move_y = if tick.is_multiple_of(3) { 0.75 } else { -0.25 };
        input.actions.insert("move_x".into(), move_x);
        input.actions.insert("move_y".into(), move_y);
        if tick.is_multiple_of(4) {
            input.actions.insert("boost".into(), 1.0);
        }
        if tick.is_multiple_of(7) {
            input.actions.insert("jump".into(), 1.0);
        }
        input
    }

    #[test]
    fn multithreaded_120_tick_determinism_parity_and_monotonic_frame_seq() {
        let mut sync_engine = build_test_engine(true);
        let async_engine = build_test_engine(true);
        let driver = AsyncSimDriver::new(async_engine).expect("spawn async sim driver");
        assert!(driver.stats().running);

        let mut last_seq = 0u64;
        let mut consumed = 0u64;

        for tick in 0..120u32 {
            let input = varied_input(tick);
            sync_engine
                .step(input.clone())
                .expect("synchronous engine step");
            driver.step_ticks(1, input);

            // Exercise overlapped consumption alongside active stepping.
            if let Some(frame) = driver.try_take_frame() {
                assert!(
                    frame.frame_seq > last_seq,
                    "frame_seq must be strictly monotonic: prev={last_seq}, cur={}",
                    frame.frame_seq
                );
                last_seq = frame.frame_seq;
                consumed += 1;
                driver.recycle_frame(frame);
            }

            if tick == 39 || tick == 79 {
                let async_hash = driver.query_state_hash().expect("mid-run state hash");
                let sync_hash = sync_engine.state_hash().expect("sync state hash");
                assert_eq!(
                    async_hash,
                    sync_hash,
                    "bit-exact state_hash mismatch at tick {}",
                    tick + 1
                );
            }
        }

        let final_async_hash = driver.query_state_hash().expect("final async state hash");
        let final_sync_hash = sync_engine.state_hash().expect("final sync state hash");
        assert_eq!(final_async_hash, final_sync_hash);
        assert_eq!(driver.query_tick().expect("query tick"), 120);

        if let Some(frame) = driver.try_take_frame() {
            assert!(frame.frame_seq > last_seq);
            assert_eq!(frame.tick, 119);
            assert!(!frame.entities.is_empty());
            assert!(!frame.particles.is_empty());
            assert!(!frame.trails.is_empty());
            consumed += 1;
            driver.recycle_frame(frame);
        }

        let stats = driver.stats();
        assert!(stats.running);
        assert_eq!(stats.ticks_stepped, 120);
        assert_eq!(stats.frames_published, 120);
        assert_eq!(stats.frames_consumed, consumed);
        assert_eq!(
            stats.frames_consumed + stats.dropped_stale_frames,
            stats.frames_published
        );
        assert!(stats.buffer_reuses > 0);
        assert!(driver.last_error().is_none());

        let returned_engine = driver.shutdown().expect("clean shutdown returns Engine");
        assert_eq!(returned_engine.tick(), 120);
        assert_eq!(
            returned_engine.state_hash().expect("returned hash"),
            final_sync_hash
        );
        assert_eq!(
            returned_engine.checkpoint().expect("async cp").checksum,
            sync_engine.checkpoint().expect("sync cp").checksum
        );
    }

    #[test]
    fn pause_resume_and_shutdown_never_deadlock_even_while_holding_frame() {
        let engine = build_test_engine(false);
        let driver = AsyncSimDriver::new(engine).expect("spawn async sim driver");

        for tick in 0..10u32 {
            driver.step_ticks(1, varied_input(tick));
        }
        let hash_before_pause = driver.query_state_hash().expect("hash before pause");
        assert_eq!(driver.stats().ticks_stepped, 10);

        // Hold a frame without recycling while pausing, stepping, querying, and shutting down.
        let held_frame = driver
            .try_take_frame()
            .expect("frame published after 10 ticks");
        assert_eq!(held_frame.tick, 9);

        let t0 = Instant::now();
        driver.set_paused(true);
        for tick in 10..35u32 {
            driver.send_input(varied_input(tick));
            driver.step_ticks(1, varied_input(tick));
        }
        let hash_while_paused = driver.query_state_hash().expect("hash while paused");
        assert_eq!(
            hash_while_paused, hash_before_pause,
            "simulation must not advance while paused"
        );
        assert!(driver.is_paused());
        assert_eq!(driver.stats().ticks_stepped, 10);

        driver.set_paused(false);
        driver.step_ticks(5, varied_input(42));
        let hash_after_resume = driver.query_state_hash().expect("hash after resume");
        assert_ne!(
            hash_after_resume, hash_before_pause,
            "simulation must resume stepping after set_paused(false)"
        );
        assert!(!driver.is_paused());
        assert_eq!(driver.stats().ticks_stepped, 15);

        // Shutdown while `held_frame` is STILL owned by the main thread must not deadlock.
        let returned_engine = driver
            .shutdown()
            .expect("shutdown while holding frame must not deadlock");
        assert_eq!(returned_engine.tick(), 15);
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "pause/resume/shutdown completed promptly without deadlock"
        );
        drop(held_frame);
    }

    #[test]
    fn zero_buffer_reallocations_after_warmup_in_steady_state() {
        let engine = build_test_engine(false);
        let driver = AsyncSimDriver::new(engine).expect("spawn async sim driver");

        // Warm all 3 triple-buffer slots so every pooled ExtractedFrameBuffer reaches
        // steady-state capacity.
        let mut warmed = Vec::with_capacity(DEFAULT_ASYNC_SIM_BUFFER_SLOTS);
        for i in 0..DEFAULT_ASYNC_SIM_BUFFER_SLOTS {
            driver.step_ticks(1, varied_input(i as u32));
            let _ = driver.query_tick().expect("sync warmup tick");
            let frame = driver.try_take_frame().expect("warmed frame");
            warmed.push(frame);
        }
        let baseline_caps = warmed[0].capacities();
        assert!(baseline_caps.0 >= 1, "entity capacity warmed");
        for frame in warmed {
            assert_eq!(frame.capacities(), baseline_caps);
            driver.recycle_frame(frame);
        }

        let mut prev_seq = DEFAULT_ASYNC_SIM_BUFFER_SLOTS as u64;
        for step in 0..150u32 {
            driver.step_ticks(1, varied_input(step));
            let _ = driver.query_tick().expect("sync steady tick");
            let frame = driver
                .try_take_frame()
                .expect("published steady-state frame");
            assert!(
                frame.frame_seq > prev_seq,
                "monotonic frame_seq in steady state"
            );
            prev_seq = frame.frame_seq;
            assert_eq!(
                frame.capacities(),
                baseline_caps,
                "ExtractedFrameBuffer outer Vec reallocated on steady-state frame {step}"
            );
            driver.recycle_frame(frame);
        }

        let stats = driver.stats();
        assert_eq!(stats.ticks_stepped, 153);
        assert_eq!(stats.frames_published, 153);
        assert_eq!(stats.frames_consumed, 153);
        assert_eq!(stats.dropped_stale_frames, 0);
        assert_eq!(stats.buffer_reuses, 150);

        let engine = driver.shutdown().expect("shutdown");
        assert_eq!(engine.tick(), 153);
    }

    #[test]
    fn send_input_and_step_latest_match_synchronous_stepping() {
        let mut sync_engine = build_test_engine(false);
        let async_engine = build_test_engine(false);
        let driver = AsyncSimDriver::new(async_engine).expect("spawn driver");

        for block in 0..10u32 {
            let input = varied_input(block);
            driver.send_input(input.clone());
            driver.step_latest(3);
            for _ in 0..3 {
                sync_engine.step(input.clone()).expect("sync step");
            }
        }

        assert_eq!(
            driver.query_state_hash().expect("async hash"),
            sync_engine.state_hash().expect("sync hash")
        );
        let stats = driver.stats();
        assert_eq!(stats.ticks_stepped, 30);
        assert_eq!(stats.frames_published, 10);

        let engine = driver.shutdown().expect("shutdown");
        assert_eq!(engine.tick(), 30);
    }

    #[test]
    fn drop_without_explicit_shutdown_joins_worker_cleanly() {
        let engine = build_test_engine(false);
        let driver = AsyncSimDriver::new(engine).expect("spawn driver");
        let shared = Arc::clone(&driver.shared);
        driver.step_ticks(4, varied_input(1));
        let _ = driver.query_tick().expect("sync before drop");
        assert!(shared.running.load(Ordering::Acquire));

        let t0 = Instant::now();
        drop(driver);
        assert!(
            !shared.running.load(Ordering::Acquire),
            "worker thread must exit before Drop returns"
        );
        assert!(t0.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn worker_thread_is_named_kiln_sim_worker_and_drops_stale_frames_under_burst() {
        static OBSERVED_THREAD_NAME: Mutex<Option<String>> = Mutex::new(None);

        fn capture_worker_thread_name(
            _world: &mut engine_core::EngineWorld,
            _ctx: &engine_core::TickContext,
        ) -> Result<()> {
            let mut guard = OBSERVED_THREAD_NAME
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = thread::current().name().map(str::to_owned);
            Ok(())
        }

        let mut builder = EngineBuilder::new();
        builder
            .register_action("move_x", "Horizontal move", -1.0, 1.0)
            .expect("register move_x");
        builder
            .register_action("move_y", "Vertical move", -1.0, 1.0)
            .expect("register move_y");
        builder
            .register_action("boost", "Boost toggle", 0.0, 1.0)
            .expect("register boost");
        builder
            .register_action("jump", "Jump trigger", 0.0, 1.0)
            .expect("register jump");
        builder
            .add_system(
                SystemDescriptor::new("test.capture_worker_thread_name"),
                capture_worker_thread_name,
            )
            .expect("register thread-name probe");

        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "a3000000-0000-4000-8000-000000000001",
            "label": "Worker Thread Name Probe",
            "entities": {}
        }))
        .expect("valid scene");
        let engine = builder.build(scene, 7).expect("build engine");

        let driver = AsyncSimDriver::new(engine).expect("spawn driver");
        for tick in 0..40u32 {
            driver.step_ticks(1, varied_input(tick));
        }
        assert_eq!(driver.query_tick().expect("query tick"), 40);

        let name = OBSERVED_THREAD_NAME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(name.as_deref(), Some(ASYNC_SIM_WORKER_THREAD_NAME));

        let latest = driver.try_take_frame().expect("latest frame available");
        assert_eq!(latest.tick, 39);
        assert_eq!(latest.frame_seq, 40);
        driver.recycle_frame(latest);

        let stats = driver.stats();
        assert_eq!(stats.ticks_stepped, 40);
        assert_eq!(stats.frames_published, 40);
        assert_eq!(stats.frames_consumed, 1);
        assert_eq!(stats.dropped_stale_frames, 39);

        let engine = driver.shutdown().expect("shutdown");
        assert_eq!(engine.tick(), 40);
    }
}
