//! Non-blocking double-buffered GPU timestamp pass profiler.
//!
//! Uses `wgpu::Features::TIMESTAMP_QUERY` with `wgpu::RenderPassTimestampWrites`
//! and `wgpu::ComputePassTimestampWrites`, plus a two-slot resolve/staging ring
//! read back via `map_async` + non-blocking `device.poll(wgpu::PollType::Poll)`
//! so profiling never stalls a frame. Gracefully degrades to a zero-overhead
//! no-op on WebGL2 and adapters without timestamp query support.

use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

/// Maximum render passes timed in a single frame (2 timestamp queries per pass).
pub const MAX_PASSES_PER_FRAME: usize = 64;
/// Total timestamp queries allocated per ring slot (`128 * 8 = 1024` bytes, 256-byte aligned).
pub const QUERIES_PER_FRAME: u32 = (MAX_PASSES_PER_FRAME * 2) as u32;
const BUFFER_BYTES: u64 = (QUERIES_PER_FRAME as u64) * std::mem::size_of::<u64>() as u64;
const RING_SLOTS: usize = 2;

const MAP_IDLE: u8 = 0;
const MAP_PENDING: u8 = 1;
const MAP_READY_OK: u8 = 2;
const MAP_READY_ERR: u8 = 3;

/// High-level render or compute pass category aggregated into [`GpuPassTimings`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassCategory {
    Cull,
    ZPrepass,
    Lighting25d,
    Shadows,
    Opaque,
    Sky,
    Transparent,
    Post,
}

/// Latest resolved per-pass GPU timings in milliseconds.
///
/// Presentation-only telemetry; never enters simulation state or checkpoints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuPassTimings {
    pub supported: bool,
    pub total_ms: f32,
    #[serde(default)]
    pub cull_ms: f32,
    #[serde(default)]
    pub z_prepass_ms: f32,
    #[serde(default)]
    pub lighting_25d_ms: f32,
    pub shadows_ms: f32,
    pub opaque_ms: f32,
    pub sky_ms: f32,
    pub transparent_ms: f32,
    pub post_ms: f32,
    pub samples: u64,
}

/// Zero-allocation snapshot of per-frame GPU draw counts, culling telemetry,
/// meshlet tasks, and resolved per-pass GPU timings.
///
/// Presentation-only telemetry; never enters simulation state or checkpoints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuFrameStats {
    pub draw_calls: u32,
    pub indirect_draws: u32,
    pub culled_instances: u32,
    pub meshlets_drawn: u32,
    pub pass_timings: GpuPassTimings,
}

impl GpuPassTimings {
    /// Accumulate a slice of raw `(begin_tick, end_tick)` pairs paired with
    /// their [`PassCategory`] using the queue's `timestamp_period_ns` (ns/tick).
    pub fn from_raw_timestamps(
        categories: &[PassCategory],
        timestamps: &[u64],
        timestamp_period_ns: f32,
        previous_samples: u64,
    ) -> Self {
        let mut timings = Self {
            supported: true,
            samples: previous_samples.saturating_add(1),
            ..Default::default()
        };
        if !timestamp_period_ns.is_finite() || timestamp_period_ns <= 0.0 {
            return timings;
        }
        let period_ms = f64::from(timestamp_period_ns) / 1_000_000.0;
        let mut cull = 0.0_f64;
        let mut z_prepass = 0.0_f64;
        let mut lighting_25d = 0.0_f64;
        let mut shadows = 0.0_f64;
        let mut opaque = 0.0_f64;
        let mut sky = 0.0_f64;
        let mut transparent = 0.0_f64;
        let mut post = 0.0_f64;

        for (index, &category) in categories.iter().enumerate() {
            let begin_idx = index * 2;
            let end_idx = begin_idx + 1;
            let (Some(&begin), Some(&end)) = (timestamps.get(begin_idx), timestamps.get(end_idx))
            else {
                break;
            };
            if end < begin {
                continue;
            }
            let elapsed_ms = (end - begin) as f64 * period_ms;
            if !elapsed_ms.is_finite() || elapsed_ms < 0.0 {
                continue;
            }
            match category {
                PassCategory::Cull => cull += elapsed_ms,
                PassCategory::ZPrepass => z_prepass += elapsed_ms,
                PassCategory::Lighting25d => lighting_25d += elapsed_ms,
                PassCategory::Shadows => shadows += elapsed_ms,
                PassCategory::Opaque => opaque += elapsed_ms,
                PassCategory::Sky => sky += elapsed_ms,
                PassCategory::Transparent => transparent += elapsed_ms,
                PassCategory::Post => post += elapsed_ms,
            }
        }

        timings.cull_ms = cull as f32;
        timings.z_prepass_ms = z_prepass as f32;
        timings.lighting_25d_ms = lighting_25d as f32;
        timings.shadows_ms = shadows as f32;
        timings.opaque_ms = opaque as f32;
        timings.sky_ms = sky as f32;
        timings.transparent_ms = transparent as f32;
        timings.post_ms = post as f32;
        timings.total_ms =
            (cull + z_prepass + lighting_25d + shadows + opaque + sky + transparent + post) as f32;
        timings
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotState {
    Idle,
    Mapping { byte_len: u64 },
}

struct ProfilerSlot {
    query_set: wgpu::QuerySet,
    resolve_buffer: wgpu::Buffer,
    staging_buffer: wgpu::Buffer,
    recorded: Vec<PassCategory>,
    state: SlotState,
    map_status: Arc<AtomicU8>,
}

impl ProfilerSlot {
    fn new(device: &wgpu::Device, slot_index: usize) -> Self {
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some(if slot_index == 0 {
                "GPU pass profiler queries [0]"
            } else {
                "GPU pass profiler queries [1]"
            }),
            ty: wgpu::QueryType::Timestamp,
            count: QUERIES_PER_FRAME,
        });
        let resolve_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(if slot_index == 0 {
                "GPU pass profiler resolve [0]"
            } else {
                "GPU pass profiler resolve [1]"
            }),
            size: BUFFER_BYTES,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let staging_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(if slot_index == 0 {
                "GPU pass profiler staging [0]"
            } else {
                "GPU pass profiler staging [1]"
            }),
            size: BUFFER_BYTES,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            query_set,
            resolve_buffer,
            staging_buffer,
            recorded: Vec::with_capacity(MAX_PASSES_PER_FRAME),
            state: SlotState::Idle,
            map_status: Arc::new(AtomicU8::new(MAP_IDLE)),
        }
    }
}

/// Non-blocking double-buffered GPU timestamp query ring.
pub struct GpuProfiler {
    supported: bool,
    slots: Vec<ProfilerSlot>,
    next_slot: usize,
    active_slot: Option<usize>,
    resolved_this_frame: bool,
    latest: GpuPassTimings,
}

impl GpuProfiler {
    /// Construct a disabled, zero-allocation no-op profiler.
    pub fn disabled() -> Self {
        Self {
            supported: false,
            slots: Vec::new(),
            next_slot: 0,
            active_slot: None,
            resolved_this_frame: false,
            latest: GpuPassTimings::default(),
        }
    }

    /// Construct a profiler on `device`. Only allocates GPU query/staging
    /// resources when `enabled` is true AND `device.features()` actually
    /// includes `wgpu::Features::TIMESTAMP_QUERY`.
    pub fn new(device: &wgpu::Device, enabled: bool) -> Self {
        if !enabled || !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return Self::disabled();
        }
        let slots = (0..RING_SLOTS)
            .map(|idx| ProfilerSlot::new(device, idx))
            .collect();
        Self {
            supported: true,
            slots,
            next_slot: 0,
            active_slot: None,
            resolved_this_frame: false,
            latest: GpuPassTimings {
                supported: true,
                ..Default::default()
            },
        }
    }

    /// Whether timestamp queries are supported and active on this device.
    pub fn is_supported(&self) -> bool {
        self.supported
    }

    /// Latest non-blocking resolved pass timings.
    pub fn timings(&self) -> GpuPassTimings {
        self.latest
    }

    /// Poll any completed async staging buffer readbacks without blocking.
    pub fn poll_readback(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if !self.supported {
            return;
        }
        let any_mapping = self
            .slots
            .iter()
            .any(|slot| matches!(slot.state, SlotState::Mapping { .. }));
        if !any_mapping {
            return;
        }
        // Strictly non-blocking poll: advances completed callbacks without stalling.
        let _ = device.poll(wgpu::PollType::Poll);
        let period_ns = queue.get_timestamp_period();
        for slot in &mut self.slots {
            let SlotState::Mapping { byte_len } = slot.state else {
                continue;
            };
            match slot.map_status.load(Ordering::Acquire) {
                MAP_PENDING => {}
                MAP_READY_OK => {
                    if let Ok(mapped) = slot.staging_buffer.slice(0..byte_len).get_mapped_range() {
                        let timestamps: &[u64] = bytemuck::cast_slice(&mapped);
                        self.latest = GpuPassTimings::from_raw_timestamps(
                            &slot.recorded,
                            timestamps,
                            period_ns,
                            self.latest.samples,
                        );
                    }
                    slot.staging_buffer.unmap();
                    slot.recorded.clear();
                    slot.map_status.store(MAP_IDLE, Ordering::Release);
                    slot.state = SlotState::Idle;
                }
                _ => {
                    slot.recorded.clear();
                    slot.map_status.store(MAP_IDLE, Ordering::Release);
                    slot.state = SlotState::Idle;
                }
            }
        }
    }

    /// Begin a new frame: harvest any completed prior readbacks and claim an
    /// idle slot from the double-buffered ring (or skip profiling if all slots
    /// are still in flight on the GPU).
    pub fn begin_frame(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.active_slot = None;
        self.resolved_this_frame = false;
        if !self.supported {
            return;
        }
        self.poll_readback(device, queue);
        for offset in 0..self.slots.len() {
            let idx = (self.next_slot + offset) % self.slots.len();
            if self.slots[idx].state == SlotState::Idle {
                self.slots[idx].recorded.clear();
                self.active_slot = Some(idx);
                self.next_slot = (idx + 1) % self.slots.len();
                return;
            }
        }
    }

    /// Discard any unsubmitted recordings for the current frame (e.g. on
    /// surface timeout/outdated or frame error before `queue.submit`).
    pub fn abort_frame(&mut self) {
        if let Some(idx) = self.active_slot.take() {
            self.slots[idx].recorded.clear();
        }
        self.resolved_this_frame = false;
    }

    /// Synchronously wait for any pending staging buffer readbacks to finish
    /// (intended for offscreen benchmarks/tests, never interactive frame loops).
    pub fn flush_readback_blocking(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if !self.supported {
            return;
        }
        let any_mapping = self
            .slots
            .iter()
            .any(|slot| matches!(slot.state, SlotState::Mapping { .. }));
        if !any_mapping {
            return;
        }
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(5)),
        });
        self.poll_readback(device, queue);
    }

    /// Allocate a begin/end timestamp pair for one render pass in `category`.
    /// Returns `None` with zero overhead when unsupported, when all ring slots
    /// are busy, or when the per-frame pass budget is full.
    pub fn begin_pass(
        &mut self,
        category: PassCategory,
    ) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let idx = self.active_slot?;
        let slot = &mut self.slots[idx];
        if slot.recorded.len() >= MAX_PASSES_PER_FRAME {
            return None;
        }
        let begin_index = (slot.recorded.len() * 2) as u32;
        slot.recorded.push(category);
        Some(wgpu::RenderPassTimestampWrites {
            query_set: &slot.query_set,
            beginning_of_pass_write_index: Some(begin_index),
            end_of_pass_write_index: Some(begin_index + 1),
        })
    }

    /// Allocate a begin/end timestamp pair for one compute pass in `category`.
    /// Returns `None` with zero overhead when unsupported, when all ring slots
    /// are busy, or when the per-frame pass budget is full.
    pub fn begin_compute_pass(
        &mut self,
        category: PassCategory,
    ) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let idx = self.active_slot?;
        let slot = &mut self.slots[idx];
        if slot.recorded.len() >= MAX_PASSES_PER_FRAME {
            return None;
        }
        let begin_index = (slot.recorded.len() * 2) as u32;
        slot.recorded.push(category);
        Some(wgpu::ComputePassTimestampWrites {
            query_set: &slot.query_set,
            beginning_of_pass_write_index: Some(begin_index),
            end_of_pass_write_index: Some(begin_index + 1),
        })
    }

    /// Encode `resolve_query_set` + `copy_buffer_to_buffer` into the final
    /// command encoder of the frame right before `queue.submit`.
    pub fn resolve_and_copy(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(idx) = self.active_slot else {
            return;
        };
        let slot = &self.slots[idx];
        let query_count = (slot.recorded.len() * 2) as u32;
        if query_count == 0 {
            return;
        }
        let byte_len = u64::from(query_count) * std::mem::size_of::<u64>() as u64;
        encoder.resolve_query_set(&slot.query_set, 0..query_count, &slot.resolve_buffer, 0);
        encoder.copy_buffer_to_buffer(&slot.resolve_buffer, 0, &slot.staging_buffer, 0, byte_len);
        self.resolved_this_frame = true;
    }

    /// Initiate non-blocking `map_async` on the slot submitted in the just-finished
    /// `queue.submit` call. Must be called immediately after `queue.submit`.
    pub fn finish_frame_after_submit(&mut self) {
        let Some(idx) = self.active_slot.take() else {
            self.resolved_this_frame = false;
            return;
        };
        if !self.resolved_this_frame {
            self.slots[idx].recorded.clear();
            return;
        }
        self.resolved_this_frame = false;
        let slot = &mut self.slots[idx];
        let query_count = (slot.recorded.len() * 2) as u32;
        if query_count == 0 {
            slot.recorded.clear();
            return;
        }
        let byte_len = u64::from(query_count) * std::mem::size_of::<u64>() as u64;
        slot.map_status.store(MAP_PENDING, Ordering::Release);
        let status = Arc::clone(&slot.map_status);
        slot.staging_buffer
            .slice(0..byte_len)
            .map_async(wgpu::MapMode::Read, move |result| {
                let code = if result.is_ok() {
                    MAP_READY_OK
                } else {
                    MAP_READY_ERR
                };
                status.store(code, Ordering::Release);
            });
        slot.state = SlotState::Mapping { byte_len };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_profiler_disabled_is_noop_and_reports_unsupported() {
        let mut profiler = GpuProfiler::disabled();
        assert!(!profiler.is_supported());
        assert_eq!(profiler.timings(), GpuPassTimings::default());
        assert!(profiler.begin_pass(PassCategory::Opaque).is_none());
        assert!(profiler.begin_compute_pass(PassCategory::Cull).is_none());
        assert!(
            profiler
                .begin_compute_pass(PassCategory::Lighting25d)
                .is_none()
        );
        profiler.finish_frame_after_submit();
        profiler.abort_frame();
        assert_eq!(profiler.timings().samples, 0);
    }

    #[test]
    fn gpu_profiler_aggregates_pass_categories_and_converts_period_ns_to_ms() {
        let categories = [
            PassCategory::Cull,
            PassCategory::ZPrepass,
            PassCategory::Lighting25d,
            PassCategory::Shadows,
            PassCategory::Shadows,
            PassCategory::Opaque,
            PassCategory::Sky,
            PassCategory::Transparent,
            PassCategory::Post,
            PassCategory::Post,
        ];
        // Period = 25.0 ns/tick => 40,000 ticks = 1.0 ms.
        let timestamps = [
            0, 6_000, // Cull: 6k ticks = 0.15 ms
            6_000, 18_000, // ZPrepass: 12k ticks = 0.30 ms
            18_000, 26_000, // Lighting25d: 8k ticks = 0.20 ms
            30_000, 60_000, // Shadows #1: 30k ticks = 0.75 ms
            62_000, 76_000, // Shadows #2: 14k ticks = 0.35 ms -> total shadows = 1.10 ms
            80_000, 160_000, // Opaque: 80k ticks = 2.00 ms
            160_000, 168_000, // Sky: 8k ticks = 0.20 ms
            170_000, 178_000, // Transparent: 8k ticks = 0.20 ms
            180_000, 200_000, // Post #1: 20k ticks = 0.50 ms
            200_000, 216_000, // Post #2: 16k ticks = 0.40 ms -> total post = 0.90 ms
        ];
        let timings = GpuPassTimings::from_raw_timestamps(&categories, &timestamps, 25.0, 4);
        assert!(timings.supported);
        assert_eq!(timings.samples, 5);
        assert!((timings.cull_ms - 0.15).abs() < 1e-4, "{timings:?}");
        assert!((timings.z_prepass_ms - 0.30).abs() < 1e-4, "{timings:?}");
        assert!((timings.lighting_25d_ms - 0.20).abs() < 1e-4, "{timings:?}");
        assert!((timings.shadows_ms - 1.10).abs() < 1e-4, "{timings:?}");
        assert!((timings.opaque_ms - 2.00).abs() < 1e-4, "{timings:?}");
        assert!((timings.sky_ms - 0.20).abs() < 1e-4, "{timings:?}");
        assert!((timings.transparent_ms - 0.20).abs() < 1e-4, "{timings:?}");
        assert!((timings.post_ms - 0.90).abs() < 1e-4, "{timings:?}");
        assert!((timings.total_ms - 5.05).abs() < 1e-4, "{timings:?}");

        // Round-trip serde verification for both GpuPassTimings and GpuFrameStats.
        let json = serde_json::to_string(&timings).expect("serialize timings");
        let parsed: GpuPassTimings = serde_json::from_str(&json).expect("deserialize timings");
        assert_eq!(parsed, timings);

        let stats = GpuFrameStats {
            draw_calls: 12,
            indirect_draws: 4,
            culled_instances: 256,
            meshlets_drawn: 1024,
            pass_timings: timings,
        };
        let stats_json = serde_json::to_string(&stats).expect("serialize frame stats");
        let parsed_stats: GpuFrameStats =
            serde_json::from_str(&stats_json).expect("deserialize frame stats");
        assert_eq!(parsed_stats, stats);
    }

    #[test]
    fn gpu_profiler_ignores_inverted_or_invalid_period_timestamps() {
        let categories = [PassCategory::Opaque, PassCategory::Post];
        let timestamps = [500, 100, 200, 400]; // First pair inverted (end < begin).
        let t = GpuPassTimings::from_raw_timestamps(&categories, &timestamps, 1_000.0, 0);
        assert_eq!(t.opaque_ms, 0.0);
        assert!((t.post_ms - 0.2).abs() < 1e-4);
        assert!((t.total_ms - 0.2).abs() < 1e-4);

        let bad_period = GpuPassTimings::from_raw_timestamps(&categories, &timestamps, f32::NAN, 0);
        assert!(bad_period.supported);
        assert_eq!(bad_period.total_ms, 0.0);
    }
}
