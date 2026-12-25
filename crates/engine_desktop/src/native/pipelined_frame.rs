//! Pipelined double-buffered presentation frame snapshot pool for native desktop.
//!
//! Strictly presentation-only: buffers read-only extracted render snapshots
//! (`RenderEntity`, `ParticleRenderInstance`, `TrailRenderStrip`, presentation tick,
//! interpolation alpha, presentation time, and monotonic `frame_seq`) without ever
//! mutating simulation state (`Engine` / `EngineWorld`) or affecting deterministic
//! checkpoints.
//!
//! Uses only safe `std::sync::{Arc, Condvar, Mutex}` synchronization with zero `unsafe`.

use engine_core::{EngineWorld, RenderEntity};
use engine_features::{
    ParticleEmitter, ParticleExtractionScratch, ParticleRenderInstance, TrailEmitter,
    TrailRenderStrip, TrailState, extract_particles_with_scratch, extract_trails_into,
};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// Default bounded slot count for the double-buffered ping-pong snapshot pool.
pub const DEFAULT_BUFFER_SLOTS: usize = 2;

/// Upper bound on pool slot count when explicitly configured.
pub const MAX_BUFFER_SLOTS: usize = 4;

/// Telemetry counters for the pipelined presentation frame buffer pool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct PipelinedFrameStats {
    pub published_frames: u64,
    pub consumed_frames: u64,
    pub dropped_stale_frames: u64,
    pub buffer_reuses: u64,
    pub max_entity_capacity: usize,
    pub overlap_enabled: bool,
}

/// Reusable owned snapshot of read-only presentation data for a single frame.
///
/// Calling [`ExtractedFrameBuffer::clear_preserving_capacity`] resets all slice lengths
/// and scalar metadata without releasing backing `Vec` allocations, allowing steady-state
/// frames to extract and present with zero outer `Vec` reallocations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtractedFrameBuffer {
    pub entities: Vec<RenderEntity>,
    pub particles: Vec<ParticleRenderInstance>,
    pub trails: Vec<TrailRenderStrip>,
    pub camera: Option<engine_features::FollowCameraView>,
    pub sprite_batches: Option<Arc<engine_model::SpriteBatches2d>>,
    pub tick: u64,
    pub presentation_alpha: f32,
    pub presentation_time: f32,
    pub frame_seq: u64,
}

fn copy_slice_preserving_capacity<T: Clone>(dst: &mut Vec<T>, src: &[T]) {
    let overlap = dst.len().min(src.len());
    for (slot, item) in dst.iter_mut().zip(src.iter()).take(overlap) {
        slot.clone_from(item);
    }
    if src.len() < dst.len() {
        dst.truncate(src.len());
    } else if src.len() > dst.len() {
        dst.extend_from_slice(&src[overlap..]);
    }
}

impl ExtractedFrameBuffer {
    /// Construct an empty reusable frame buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a frame buffer pre-sized to avoid initial growth reallocations.
    pub fn with_capacity(entities: usize, particles: usize, trails: usize) -> Self {
        Self {
            entities: Vec::with_capacity(entities),
            particles: Vec::with_capacity(particles),
            trails: Vec::with_capacity(trails),
            camera: None,
            sprite_batches: None,
            tick: 0,
            presentation_alpha: 0.0,
            presentation_time: 0.0,
            frame_seq: 0,
        }
    }

    /// Clear all buffered slices and reset scalar metadata while retaining `Vec` capacities.
    pub fn clear_preserving_capacity(&mut self) {
        self.entities.clear();
        self.particles.clear();
        self.trails.clear();
        self.camera = None;
        self.sprite_batches = None;
        self.tick = 0;
        self.presentation_alpha = 0.0;
        self.presentation_time = 0.0;
        self.frame_seq = 0;
    }

    /// Reset transient metadata while retaining existing `entities`, `particles`, and `trails`
    /// elements so the next `populate_from_slices` / `extract_from_world` overwrites them
    /// in-place via `clone_from` without dropping and reallocating inner `String`/`Vec` buffers.
    fn reset_for_reuse(&mut self) {
        self.camera = None;
        self.sprite_batches = None;
        self.tick = 0;
        self.presentation_alpha = 0.0;
        self.presentation_time = 0.0;
        self.frame_seq = 0;
    }

    /// Populate this buffer from read-only presentation slices while preserving existing
    /// `Vec` capacities so steady-state frames perform zero outer `Vec` reallocations.
    #[allow(clippy::too_many_arguments)]
    pub fn populate_from_slices(
        &mut self,
        entities: &[RenderEntity],
        particles: &[ParticleRenderInstance],
        trails: &[TrailRenderStrip],
        tick: u64,
        presentation_alpha: f32,
        presentation_time: f32,
        frame_seq: u64,
    ) {
        copy_slice_preserving_capacity(&mut self.entities, entities);
        copy_slice_preserving_capacity(&mut self.particles, particles);
        copy_slice_preserving_capacity(&mut self.trails, trails);
        self.tick = tick;
        self.presentation_alpha = presentation_alpha;
        self.presentation_time = presentation_time;
        self.frame_seq = frame_seq;
    }

    /// Extract read-only presentation entities, particles, and trails directly from a world
    /// into this buffer while preserving allocated capacities. Never mutates `world`.
    #[allow(clippy::too_many_arguments)]
    pub fn extract_from_world(
        &mut self,
        entities: &[RenderEntity],
        world: &EngineWorld,
        particle_scratch: &mut ParticleExtractionScratch,
        tick: u64,
        presentation_alpha: f32,
        presentation_time: f32,
        frame_seq: u64,
    ) -> crate::Result<()> {
        copy_slice_preserving_capacity(&mut self.entities, entities);
        if world.has_component_type::<ParticleEmitter>() {
            extract_particles_with_scratch(world, particle_scratch, &mut self.particles)?;
        } else {
            self.particles.clear();
        }
        if world.has_component_type::<TrailEmitter>()
            || world.has_component_type::<TrailState>()
            || world.has_component_type::<ParticleEmitter>()
        {
            extract_trails_into(world, &mut self.trails)?;
        } else {
            self.trails.clear();
        }
        self.camera = engine_features::follow_camera_view(world)?;
        self.sprite_batches = None;
        self.tick = tick;
        self.presentation_alpha = presentation_alpha;
        self.presentation_time = presentation_time;
        self.frame_seq = frame_seq;
        Ok(())
    }

    /// Return the current backing `(entities, particles, trails)` capacities.
    pub fn capacities(&self) -> (usize, usize, usize) {
        (
            self.entities.capacity(),
            self.particles.capacity(),
            self.trails.capacity(),
        )
    }
}

#[derive(Debug)]
struct PooledBuffer {
    buffer: ExtractedFrameBuffer,
    reused: bool,
}

#[derive(Debug)]
struct ChannelState {
    slot_count: usize,
    recycle_pool: Vec<PooledBuffer>,
    pending: Option<ExtractedFrameBuffer>,
    next_seq: u64,
    closed: bool,
    stats: PipelinedFrameStats,
}

impl ChannelState {
    fn pop_recycled(&mut self) -> Option<ExtractedFrameBuffer> {
        let pooled = self.recycle_pool.pop()?;
        if pooled.reused {
            self.stats.buffer_reuses = self.stats.buffer_reuses.saturating_add(1);
        }
        self.stats.max_entity_capacity = self
            .stats
            .max_entity_capacity
            .max(pooled.buffer.entities.capacity());
        Some(pooled.buffer)
    }

    fn push_recycled(&mut self, buffer: ExtractedFrameBuffer) {
        self.stats.max_entity_capacity = self
            .stats
            .max_entity_capacity
            .max(buffer.entities.capacity());
        if self.recycle_pool.len() < self.slot_count {
            self.recycle_pool.push(PooledBuffer {
                buffer,
                reused: true,
            });
        }
    }
}

#[derive(Debug)]
struct ChannelInner {
    state: Mutex<ChannelState>,
    producer_ready: Condvar,
    consumer_ready: Condvar,
}

/// Bounded 2-slot double-buffered latest-wins channel for pipelining read-only frame
/// snapshots between simulation extraction and presentation encoding/rendering.
///
/// The producer acquires a recycled [`ExtractedFrameBuffer`], fills it, and publishes it.
/// If a previous unrendered frame is still waiting in the pending slot, `publish` drops
/// the stale intermediate frame (**latest-wins**), clears it preserving capacity, and
/// immediately returns it to the recycle pool.
///
/// Safe to clone and share across threads via internal `Arc<Mutex/Condvar>`.
#[derive(Clone, Debug)]
pub struct PipelinedFrameChannel {
    inner: Arc<ChannelInner>,
}

impl Default for PipelinedFrameChannel {
    fn default() -> Self {
        Self::new()
    }
}

impl PipelinedFrameChannel {
    /// Create a 2-slot double-buffered pipelined channel with overlap enabled.
    pub fn new() -> Self {
        Self::with_options(DEFAULT_BUFFER_SLOTS, true)
    }

    /// Create a 2-slot reusable frame pool configured for single-threaded synchronous
    /// presentation (`overlap_enabled = false`).
    pub fn new_synchronous() -> Self {
        Self::with_options(DEFAULT_BUFFER_SLOTS, false)
    }

    /// Create a bounded channel with `slot_count` buffers (clamped to `2..=4`) and explicit
    /// `overlap_enabled` reporting.
    pub fn with_options(slot_count: usize, overlap_enabled: bool) -> Self {
        Self::with_capacity(slot_count, 0, 0, 0, overlap_enabled)
    }

    /// Create a bounded channel with pre-allocated per-buffer capacities.
    pub fn with_capacity(
        slot_count: usize,
        entity_capacity: usize,
        particle_capacity: usize,
        trail_capacity: usize,
        overlap_enabled: bool,
    ) -> Self {
        let slot_count = slot_count.clamp(DEFAULT_BUFFER_SLOTS, MAX_BUFFER_SLOTS);
        let mut recycle_pool = Vec::with_capacity(slot_count);
        for _ in 0..slot_count {
            recycle_pool.push(PooledBuffer {
                buffer: ExtractedFrameBuffer::with_capacity(
                    entity_capacity,
                    particle_capacity,
                    trail_capacity,
                ),
                reused: false,
            });
        }
        let max_entity_capacity = recycle_pool
            .first()
            .map_or(0, |slot| slot.buffer.entities.capacity());
        Self {
            inner: Arc::new(ChannelInner {
                state: Mutex::new(ChannelState {
                    slot_count,
                    recycle_pool,
                    pending: None,
                    next_seq: 0,
                    closed: false,
                    stats: PipelinedFrameStats {
                        max_entity_capacity,
                        overlap_enabled,
                        ..Default::default()
                    },
                }),
                producer_ready: Condvar::new(),
                consumer_ready: Condvar::new(),
            }),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, ChannelState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Non-blocking producer acquire: returns a recycled [`ExtractedFrameBuffer`] if one
    /// is currently available and the channel is open, or `None` otherwise.
    pub fn try_acquire_write(&self) -> Option<ExtractedFrameBuffer> {
        let mut state = self.lock_state();
        if state.closed {
            return None;
        }
        state.pop_recycled()
    }

    /// Blocking producer acquire: waits until a recycled buffer is available or [`Self::close`]
    /// is called. Returns `None` once the channel is closed.
    pub fn acquire_write(&self) -> Option<ExtractedFrameBuffer> {
        let mut state = self.lock_state();
        loop {
            if state.closed {
                return None;
            }
            if let Some(buffer) = state.pop_recycled() {
                return Some(buffer);
            }
            state = self
                .inner
                .producer_ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    /// Publish a filled frame snapshot into the pending slot using **latest-wins** semantics.
    ///
    /// Guarantees strictly monotonic `frame_seq` ordering: if `buffer.frame_seq` is `0` or
    /// not strictly greater than the last published sequence number, the next monotonic
    /// sequence number is assigned automatically.
    ///
    /// If an unrendered frame is already waiting in the pending slot, it is dropped as stale,
    /// cleared preserving capacity, and returned immediately to the recycle pool.
    ///
    /// Returns `true` if published, or `false` if the channel is already closed.
    pub fn publish(&self, mut buffer: ExtractedFrameBuffer) -> bool {
        let mut state = self.lock_state();
        if state.closed {
            buffer.clear_preserving_capacity();
            state.push_recycled(buffer);
            return false;
        }
        if buffer.frame_seq <= state.next_seq {
            state.next_seq = state.next_seq.saturating_add(1);
            buffer.frame_seq = state.next_seq;
        } else {
            state.next_seq = buffer.frame_seq;
        }
        state.stats.max_entity_capacity = state
            .stats
            .max_entity_capacity
            .max(buffer.entities.capacity());
        state.stats.published_frames = state.stats.published_frames.saturating_add(1);
        if let Some(mut stale) = state.pending.replace(buffer) {
            state.stats.dropped_stale_frames = state.stats.dropped_stale_frames.saturating_add(1);
            stale.reset_for_reuse();
            state.push_recycled(stale);
            self.inner.producer_ready.notify_one();
        }
        self.inner.consumer_ready.notify_one();
        true
    }

    /// Non-blocking consumer take: returns the latest pending frame snapshot if present.
    pub fn try_take(&self) -> Option<ExtractedFrameBuffer> {
        let mut state = self.lock_state();
        let buffer = state.pending.take()?;
        state.stats.consumed_frames = state.stats.consumed_frames.saturating_add(1);
        Some(buffer)
    }

    /// Blocking consumer take: waits until a pending frame snapshot is available or the
    /// channel is closed with no remaining pending frame.
    pub fn take(&self) -> Option<ExtractedFrameBuffer> {
        let mut state = self.lock_state();
        loop {
            if let Some(buffer) = state.pending.take() {
                state.stats.consumed_frames = state.stats.consumed_frames.saturating_add(1);
                return Some(buffer);
            }
            if state.closed {
                return None;
            }
            state = self
                .inner
                .consumer_ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    /// Return `buffer` to the recycle pool while preserving outer and inner `Vec`/`String`
    /// capacities for in-place `clone_from` reuse, waking any producer waiting in [`Self::acquire_write`].
    pub fn recycle(&self, mut buffer: ExtractedFrameBuffer) {
        let mut state = self.lock_state();
        buffer.reset_for_reuse();
        state.push_recycled(buffer);
        self.inner.producer_ready.notify_one();
    }

    /// Gracefully close the channel, waking all blocked producer and consumer threads.
    pub fn close(&self) {
        let mut state = self.lock_state();
        state.closed = true;
        self.inner.producer_ready.notify_all();
        self.inner.consumer_ready.notify_all();
    }

    /// Whether [`Self::close`] has been called on this channel.
    pub fn is_closed(&self) -> bool {
        self.lock_state().closed
    }

    /// Snapshot of current telemetry counters.
    pub fn stats(&self) -> PipelinedFrameStats {
        self.lock_state().stats
    }

    /// Number of recycled write buffers currently idle in the pool.
    pub fn available_write_buffers(&self) -> usize {
        self.lock_state().recycle_pool.len()
    }

    /// Whether an unconsumed frame is currently sitting in the pending slot.
    pub fn has_pending(&self) -> bool {
        self.lock_state().pending.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState, RenderEntity};
    use engine_features::{
        ParticleBlend, ParticleDimension, TrailDimension, TrailRenderPoint,
        extract_particles_with_scratch, extract_trails_into,
    };
    use serde_json::json;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    fn sample_entity(index: usize, tick: u64) -> RenderEntity {
        let mut entity: RenderEntity = serde_json::from_value(json!({
            "id": format!("entity-{index:03}"),
            "label": format!("Entity {index}"),
            "kind": "box",
            "translation": [index as f32, tick as f32 * 0.25, -2.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [0.8, 0.4, 0.2],
            "role": "prop",
            "active": true
        }))
        .expect("valid sample RenderEntity JSON");
        entity.translation[1] = tick as f32 * 0.25;
        entity
    }

    fn sample_particle(index: usize, tick: u64) -> ParticleRenderInstance {
        ParticleRenderInstance {
            emitter: format!("emitter-{}", index % 4),
            serial: (tick as u32).wrapping_mul(32).wrapping_add(index as u32),
            position: [index as f32 * 0.5, tick as f32 * 0.1, 0.0],
            size: 0.35,
            rotation: 0.25,
            billboard: None,
            velocity: Some([0.0, 1.0, 0.0]),
            color: [1.0, 0.8, 0.4, 0.9],
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            texture: Some("spark".into()),
            mesh: None,
            soft_distance: 0.0,
            dimension: ParticleDimension::Billboard,
            blend: ParticleBlend::Additive,
            layer: 0,
        }
    }

    fn sample_trail(index: usize, tick: u64) -> TrailRenderStrip {
        TrailRenderStrip {
            emitter: format!("trail-{}", index % 2),
            strip_serial: index as u32,
            particle_serial: None,
            dimension: TrailDimension::Billboard,
            texture: Some("ribbon".into()),
            soft_distance: 0.0,
            blend: ParticleBlend::Alpha,
            layer: 1,
            points: vec![
                TrailRenderPoint {
                    serial: 1,
                    position: [0.0, tick as f32 * 0.1, 0.0],
                    width: 0.2,
                    color: [0.2, 0.8, 1.0, 1.0],
                    u: 0.0,
                },
                TrailRenderPoint {
                    serial: 2,
                    position: [1.0, tick as f32 * 0.1, 0.0],
                    width: 0.1,
                    color: [0.2, 0.8, 1.0, 0.0],
                    u: 1.0,
                },
            ],
        }
    }

    #[test]
    fn zero_reallocations_after_warmup_across_500_ping_pong_frames() {
        let channel = PipelinedFrameChannel::new();
        let entities: Vec<RenderEntity> = (0..64).map(|i| sample_entity(i, 0)).collect();
        let particles: Vec<ParticleRenderInstance> =
            (0..32).map(|i| sample_particle(i, 0)).collect();
        let trails: Vec<TrailRenderStrip> = (0..8).map(|i| sample_trail(i, 0)).collect();

        // Warm up BOTH double-buffer slots simultaneously (slot 0 held by consumer while
        // producer fills slot 1).
        let mut slot0 = channel.try_acquire_write().expect("slot 0");
        slot0.populate_from_slices(&entities, &particles, &trails, 1, 0.5, 1.0 / 60.0, 0);
        assert!(channel.publish(slot0));
        let held0 = channel.try_take().expect("take slot 0");

        let mut slot1 = channel.try_acquire_write().expect("slot 1");
        slot1.populate_from_slices(&entities, &particles, &trails, 2, 0.5, 2.0 / 60.0, 0);
        assert!(channel.publish(slot1));
        assert!(
            channel.try_acquire_write().is_none(),
            "2-slot pool must be bounded while slot 0 is in consumer and slot 1 is pending"
        );
        let held1 = channel.try_take().expect("take slot 1");

        let baseline_caps_0 = held0.capacities();
        let baseline_caps_1 = held1.capacities();
        assert!(baseline_caps_0.0 >= entities.len());
        assert!(baseline_caps_0.1 >= particles.len());
        assert!(baseline_caps_0.2 >= trails.len());
        assert_eq!(baseline_caps_0, baseline_caps_1);

        channel.recycle(held0);
        channel.recycle(held1);
        assert_eq!(channel.available_write_buffers(), DEFAULT_BUFFER_SLOTS);

        // Steady-state: 500 ping-pong frames with overlapped consumer holding previous frame.
        let mut in_consumer: Option<ExtractedFrameBuffer> = None;
        let mut prev_seq = 2u64;
        for frame in 0..500u64 {
            let mut write_buf = channel
                .try_acquire_write()
                .expect("recycled slot must be available");
            let pre_caps = write_buf.capacities();
            assert_eq!(pre_caps, baseline_caps_0, "pre-fill capacity drifted");

            write_buf.populate_from_slices(
                &entities,
                &particles,
                &trails,
                frame + 3,
                0.25,
                (frame + 3) as f32 / 60.0,
                0,
            );
            assert_eq!(
                write_buf.capacities(),
                baseline_caps_0,
                "outer Vec reallocated on steady-state frame {frame}"
            );
            assert!(channel.publish(write_buf));

            if let Some(done) = in_consumer.take() {
                assert_eq!(done.capacities(), baseline_caps_0);
                channel.recycle(done);
            }

            let consumed = channel.try_take().expect("published frame available");
            assert!(consumed.frame_seq > prev_seq);
            prev_seq = consumed.frame_seq;
            assert_eq!(consumed.capacities(), baseline_caps_0);
            in_consumer = Some(consumed);
        }
        if let Some(done) = in_consumer.take() {
            channel.recycle(done);
        }

        let stats = channel.stats();
        assert_eq!(stats.published_frames, 502);
        assert_eq!(stats.consumed_frames, 502);
        assert_eq!(stats.dropped_stale_frames, 0);
        assert_eq!(stats.buffer_reuses, 500);
        assert_eq!(stats.max_entity_capacity, baseline_caps_0.0);
        assert!(stats.overlap_enabled);
    }

    #[test]
    fn latest_wins_drops_stale_frames_and_preserves_monotonic_seq_under_pressure() {
        let channel = PipelinedFrameChannel::new();
        let total_produced = 600u64;
        let entities: Vec<RenderEntity> = (0..16).map(|i| sample_entity(i, 0)).collect();
        let particles: Vec<ParticleRenderInstance> =
            (0..8).map(|i| sample_particle(i, 0)).collect();
        let trails: Vec<TrailRenderStrip> = (0..2).map(|i| sample_trail(i, 0)).collect();

        // Warm both slots so capacities remain stable throughout the stress run.
        let mut s0 = channel.try_acquire_write().unwrap();
        s0.populate_from_slices(&entities, &particles, &trails, 0, 1.0, 0.0, 0);
        assert!(channel.publish(s0));
        let t0 = channel.try_take().unwrap();
        let mut s1 = channel.try_acquire_write().unwrap();
        s1.populate_from_slices(&entities, &particles, &trails, 0, 1.0, 0.0, 0);
        assert!(channel.publish(s1));
        let t1 = channel.try_take().unwrap();
        let warmed_caps = t0.capacities();
        channel.recycle(t0);
        channel.recycle(t1);

        let tx = channel.clone();
        let rx = channel.clone();
        let start_barrier = Arc::new(Barrier::new(2));
        let tx_barrier = start_barrier.clone();
        let rx_barrier = start_barrier.clone();

        let producer = thread::spawn(move || {
            tx_barrier.wait();
            for i in 1..=total_produced {
                let mut buf = tx
                    .acquire_write()
                    .expect("channel stays open while producing");
                assert_eq!(buf.capacities(), warmed_caps);
                buf.populate_from_slices(
                    &entities,
                    &particles,
                    &trails,
                    i,
                    0.5,
                    i as f32 / 60.0,
                    0,
                );
                assert_eq!(buf.capacities(), warmed_caps);
                assert!(tx.publish(buf));
                if i % 32 == 0 {
                    thread::yield_now();
                }
            }
            tx.close();
        });

        let consumer = thread::spawn(move || {
            rx_barrier.wait();
            let mut last_seq = 0u64;
            let mut last_tick = 0u64;
            let mut observed = 0u64;
            while let Some(frame) = rx.take() {
                assert!(
                    frame.frame_seq > last_seq,
                    "consumer frame_seq must be strictly monotonic: prev={last_seq}, cur={}",
                    frame.frame_seq
                );
                assert!(
                    frame.tick > last_tick,
                    "consumer tick must advance monotonically: prev={last_tick}, cur={}",
                    frame.tick
                );
                assert_eq!(frame.entities.len(), 16);
                assert_eq!(frame.particles.len(), 8);
                assert_eq!(frame.trails.len(), 2);
                assert_eq!(frame.capacities(), warmed_caps);
                last_seq = frame.frame_seq;
                last_tick = frame.tick;
                observed += 1;
                // Recycle before simulating slower display cadence so latest-wins can drop
                // intermediate unrendered frames cleanly without starving the producer.
                rx.recycle(frame);
                thread::sleep(Duration::from_micros(250));
            }
            (observed, last_tick)
        });

        producer.join().expect("producer thread panicked");
        let (observed, last_tick) = consumer.join().expect("consumer thread panicked");

        let stats = channel.stats();
        assert_eq!(stats.published_frames, total_produced + 2);
        assert_eq!(stats.consumed_frames, observed + 2);
        assert!(
            stats.dropped_stale_frames > 0,
            "expected fast producer to drop stale frames under slow consumer pressure: {stats:?}"
        );
        assert_eq!(
            stats.consumed_frames + stats.dropped_stale_frames,
            stats.published_frames,
            "every published frame must be either consumed or counted as dropped_stale"
        );
        assert_eq!(
            last_tick, total_produced,
            "latest-wins must deliver the final published frame before closing"
        );
        assert!(stats.buffer_reuses >= total_produced);
        assert_eq!(stats.max_entity_capacity, warmed_caps.0);
        assert_eq!(channel.available_write_buffers(), DEFAULT_BUFFER_SLOTS);
    }

    #[test]
    fn close_wakes_blocked_consumer_and_blocked_producer_without_deadlock() {
        // 1. Blocked consumer on empty channel wakes on close().
        {
            let channel = PipelinedFrameChannel::new();
            let rx = channel.clone();
            let entered = Arc::new(Barrier::new(2));
            let entered_rx = entered.clone();
            let finished = Arc::new(AtomicBool::new(false));
            let finished_rx = finished.clone();

            let consumer = thread::spawn(move || {
                entered_rx.wait();
                let res = rx.take();
                finished_rx.store(true, Ordering::Release);
                res
            });

            entered.wait();
            thread::sleep(Duration::from_millis(10));
            assert!(
                !finished.load(Ordering::Acquire),
                "consumer should still be blocked before close()"
            );
            let t0 = Instant::now();
            channel.close();
            let res = consumer.join().expect("consumer join");
            assert!(res.is_none());
            assert!(
                t0.elapsed() < Duration::from_secs(2),
                "close() must promptly wake blocked consumer"
            );
            assert!(channel.is_closed());
        }

        // 2. Blocked producer on full 2-slot channel wakes on close().
        {
            let channel = PipelinedFrameChannel::new();
            // Occupy slot 0 in consumer and slot 1 in pending so recycle_pool is empty.
            let b0 = channel.try_acquire_write().unwrap();
            assert!(channel.publish(b0));
            let held_by_consumer = channel.try_take().unwrap();
            let b1 = channel.try_acquire_write().unwrap();
            assert!(channel.publish(b1));
            assert_eq!(channel.available_write_buffers(), 0);

            let tx = channel.clone();
            let entered = Arc::new(Barrier::new(2));
            let entered_tx = entered.clone();
            let finished = Arc::new(AtomicBool::new(false));
            let finished_tx = finished.clone();

            let producer = thread::spawn(move || {
                entered_tx.wait();
                let res = tx.acquire_write();
                finished_tx.store(true, Ordering::Release);
                res
            });

            entered.wait();
            thread::sleep(Duration::from_millis(10));
            assert!(
                !finished.load(Ordering::Acquire),
                "producer should still be blocked while both slots are occupied"
            );
            let t0 = Instant::now();
            channel.close();
            let res = producer.join().expect("producer join");
            assert!(res.is_none());
            assert!(
                t0.elapsed() < Duration::from_secs(2),
                "close() must promptly wake blocked producer"
            );

            // Post-close publish and acquire must fail cleanly.
            assert!(channel.try_acquire_write().is_none());
            assert!(!channel.publish(held_by_consumer));
        }
    }

    #[test]
    fn deterministic_copy_parity_between_direct_extraction_and_pooled_buffer() {
        let mut builder = EngineBuilder::new();
        builder
            .add_plugin(engine_features::FeaturesPlugin)
            .expect("register FeaturesPlugin");

        const EMITTER_ID: &str = "00000000-0000-4000-8000-000000000010";
        const TRAIL_ID: &str = "00000000-0000-4000-8000-000000000011";
        builder
            .add_system(
                engine_core::SystemDescriptor::new("test.pipelined_trail_motion")
                    .writes(engine_model::TRANSFORM),
                |world, _ctx| {
                    if let Some(t) = world.get_mut::<engine_core::Transform>(TRAIL_ID) {
                        t.translation[0] += 0.25;
                    }
                    Ok(())
                },
            )
            .expect("register motion system");

        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "a2000000-0000-4000-8000-000000000000",
            "label": "Pipelined Frame Deterministic Parity Scene",
            "entities": {
                EMITTER_ID: {
                    "label": "Sparks",
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [1.0, 2.0, 3.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.particle_emitter@1": {
                            "capacity": 32,
                            "seed": 42,
                            "autoplay": true,
                            "rate_per_second": 60,
                            "lifetime_ticks": [30, 60]
                        }
                    }
                },
                TRAIL_ID: {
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
                }
            }
        }))
        .expect("valid parity scene JSON");

        let mut engine = builder.build(scene, 1337).expect("build engine");
        let channel = PipelinedFrameChannel::new_synchronous();
        let mut direct_scratch = ParticleExtractionScratch::default();
        let mut pooled_scratch = ParticleExtractionScratch::default();
        let mut direct_particles = Vec::new();
        let mut direct_trails = Vec::new();

        for step_idx in 0..10u64 {
            engine
                .step(InputState::default())
                .expect("deterministic step");
            let hash_before =
                engine_core::canonical_hash(&engine.checkpoint().expect("checkpoint"))
                    .expect("hash");

            let tick = engine.tick().saturating_sub(1);
            let alpha = 0.5;
            let time = (engine.tick() % 60_000_000) as f32 / engine_core::TICK_HZ as f32;

            // Direct extraction baseline.
            let direct_entities = engine.presentation_ref().to_vec();
            extract_particles_with_scratch(
                engine.world(),
                &mut direct_scratch,
                &mut direct_particles,
            )
            .expect("direct particles");
            extract_trails_into(engine.world(), &mut direct_trails).expect("direct trails");

            // Pooled extraction through PipelinedFrameChannel.
            let mut buf = channel
                .try_acquire_write()
                .expect("synchronous channel always has a recycled slot");
            buf.extract_from_world(
                engine.presentation_ref(),
                engine.world(),
                &mut pooled_scratch,
                tick,
                alpha,
                time,
                0,
            )
            .expect("pooled extract_from_world");
            assert!(channel.publish(buf));
            let snapshot = channel.try_take().expect("published snapshot");

            assert_eq!(snapshot.entities, direct_entities);
            assert_eq!(snapshot.particles, direct_particles);
            assert_eq!(snapshot.trails, direct_trails);
            assert_eq!(snapshot.tick, tick);
            assert_eq!(snapshot.presentation_alpha, alpha);
            assert_eq!(snapshot.presentation_time, time);
            assert_eq!(snapshot.frame_seq, step_idx + 1);
            if step_idx >= 3 {
                assert!(
                    !snapshot.particles.is_empty(),
                    "expected live particles by step {step_idx}"
                );
                assert!(
                    !snapshot.trails.is_empty(),
                    "expected live trails by step {step_idx}"
                );
            }

            channel.recycle(snapshot);

            let hash_after = engine_core::canonical_hash(&engine.checkpoint().expect("checkpoint"))
                .expect("hash");
            assert_eq!(
                hash_before, hash_after,
                "presentation snapshot extraction must never mutate simulation state"
            );
        }

        let stats = channel.stats();
        assert_eq!(stats.published_frames, 10);
        assert_eq!(stats.consumed_frames, 10);
        assert_eq!(stats.dropped_stale_frames, 0);
        assert_eq!(stats.buffer_reuses, 9);
        assert!(!stats.overlap_enabled);
        assert!(stats.max_entity_capacity >= 2);
    }

    #[test]
    fn clear_preserving_capacity_resets_fields_without_freeing_allocations() {
        let mut buf = ExtractedFrameBuffer::with_capacity(32, 16, 4);
        let entities: Vec<RenderEntity> = (0..12).map(|i| sample_entity(i, 5)).collect();
        let particles: Vec<ParticleRenderInstance> =
            (0..6).map(|i| sample_particle(i, 5)).collect();
        let trails: Vec<TrailRenderStrip> = (0..2).map(|i| sample_trail(i, 5)).collect();
        buf.populate_from_slices(&entities, &particles, &trails, 99, 0.75, 1.65, 7);
        let caps_before = buf.capacities();

        buf.clear_preserving_capacity();
        assert!(buf.entities.is_empty());
        assert!(buf.particles.is_empty());
        assert!(buf.trails.is_empty());
        assert_eq!(buf.tick, 0);
        assert_eq!(buf.presentation_alpha, 0.0);
        assert_eq!(buf.presentation_time, 0.0);
        assert_eq!(buf.frame_seq, 0);
        assert_eq!(buf.capacities(), caps_before);
    }

    #[test]
    fn pipelined_frame_stats_serializes_expected_telemetry_schema() {
        let stats = PipelinedFrameStats {
            published_frames: 120,
            consumed_frames: 60,
            dropped_stale_frames: 60,
            buffer_reuses: 118,
            max_entity_capacity: 256,
            overlap_enabled: true,
        };
        let value = serde_json::to_value(stats).expect("serialize stats");
        assert_eq!(
            value,
            json!({
                "published_frames": 120,
                "consumed_frames": 60,
                "dropped_stale_frames": 60,
                "buffer_reuses": 118,
                "max_entity_capacity": 256,
                "overlap_enabled": true,
            })
        );
    }
}
