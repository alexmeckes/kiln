//! Exact µs quantile sketch (`Distribution`) and 64-byte frame ring (`FrameRecord`, `FrameRing`).
use super::{FRAME_RECORD_BYTES, RING_FRAMES};
use serde_json::{Value, json};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------------------------
// Quantile sketch
// ---------------------------------------------------------------------------------------------

const LOW_BINS: usize = 40_000;

/// Exact order statistics over integer µs values: 1 µs bins below 40 ms, a sparse map above. Every
/// reported statistic comes from the quantized values, so `min <= median <= p95 <= max` always
/// holds. Percentiles are nearest-rank, the CLI's definition (`engine profile`), and the median
/// of an even count is the mean of the two middle values; SPK-3 swaps in the shared
/// `engine_runtime` code for the headless runner.
#[derive(Clone, Debug, Default)]
pub struct Distribution {
    count: u64,
    total_us: u64,
    min_us: u32,
    max_us: u32,
    low: Vec<u32>,
    high: BTreeMap<u32, u32>,
}
impl Distribution {
    pub fn record_us(&mut self, us: u32) {
        if self.count == 0 {
            self.min_us = us;
            self.max_us = us;
        } else {
            self.min_us = self.min_us.min(us);
            self.max_us = self.max_us.max(us);
        }
        self.count += 1;
        self.total_us += us as u64;
        if (us as usize) < LOW_BINS {
            if self.low.is_empty() {
                self.low = vec![0; LOW_BINS];
            }
            self.low[us as usize] += 1;
        } else {
            *self.high.entry(us).or_default() += 1;
        }
    }
    /// Non-finite and negative durations are ignored (an invalid clock invalidates timing only).
    pub fn record_ms(&mut self, ms: f64) {
        if ms.is_finite() && ms >= 0. {
            self.record_us((ms * 1000.).round().min(u32::MAX as f64) as u32);
        }
    }
    pub fn count(&self) -> u64 {
        self.count
    }
    /// Resolve sorted 1-based order statistics `ks` in a single pass bounded to `[min_us..=max_us]`.
    fn quantiles_us<const N: usize>(&self, ks: [u64; N]) -> [u32; N] {
        debug_assert!(ks.windows(2).all(|pair| pair[0] <= pair[1]));
        let mut out = [self.max_us; N];
        if self.count == 0 || N == 0 {
            return out;
        }
        let mut idx = 0;
        let mut seen = 0u64;
        if !self.low.is_empty() && (self.min_us as usize) < LOW_BINS {
            let start = self.min_us as usize;
            let end = (self.max_us as usize).min(LOW_BINS - 1);
            for value in start..=end {
                let count = self.low[value];
                if count == 0 {
                    continue;
                }
                seen += count as u64;
                while idx < N && seen >= ks[idx] {
                    out[idx] = value as u32;
                    idx += 1;
                }
                if idx == N {
                    return out;
                }
            }
        }
        for (&value, &count) in &self.high {
            seen += count as u64;
            while idx < N && seen >= ks[idx] {
                out[idx] = value;
                idx += 1;
            }
            if idx == N {
                return out;
            }
        }
        out
    }
    pub fn nearest_ranks_us<const N: usize>(&self, percents: [u64; N]) -> [u32; N] {
        if self.count == 0 {
            return [0; N];
        }
        let ks = percents.map(|percent| (self.count * percent).div_ceil(100).max(1));
        self.quantiles_us(ks)
    }
    pub fn nearest_rank_us(&self, percent: u64) -> u32 {
        self.nearest_ranks_us([percent])[0]
    }
    pub fn nearest_rank_ms(&self, percent: u64) -> f64 {
        self.nearest_rank_us(percent) as f64 / 1000.
    }
    pub fn median_ms(&self) -> f64 {
        if self.count == 0 {
            return 0.;
        }
        let n = self.count;
        let us = if n.is_multiple_of(2) {
            let [lo, hi] = self.quantiles_us([n / 2, n / 2 + 1]);
            (lo as f64 + hi as f64) / 2.
        } else {
            self.quantiles_us([n.div_ceil(2)])[0] as f64
        };
        us / 1000.
    }
    pub fn max_ms(&self) -> f64 {
        self.max_us as f64 / 1000.
    }
    /// `{count, total_ms, min_ms, median_ms, p95_ms, max_ms}` as `engine profile` reports it.
    pub fn stats_json(&self) -> Value {
        let (median_ms, p95_ms) = if self.count == 0 {
            (0., 0.)
        } else {
            let n = self.count;
            let k95 = (n * 95).div_ceil(100).max(1);
            if n.is_multiple_of(2) {
                let [lo, hi, p95] = self.quantiles_us([n / 2, n / 2 + 1, k95]);
                ((lo as f64 + hi as f64) / 2000., p95 as f64 / 1000.)
            } else {
                let [med, p95] = self.quantiles_us([n.div_ceil(2), k95]);
                (med as f64 / 1000., p95 as f64 / 1000.)
            }
        };
        json!({
            "count": self.count,
            "total_ms": self.total_us as f64 / 1000.,
            "min_ms": if self.count == 0 { 0. } else { self.min_us as f64 / 1000. },
            "median_ms": median_ms,
            "p95_ms": p95_ms,
            "max_ms": self.max_ms(),
        })
    }
    pub(super) fn total_ms(&self) -> f64 {
        self.total_us as f64 / 1000.
    }
}

// ---------------------------------------------------------------------------------------------
// Frame record and ring
// ---------------------------------------------------------------------------------------------

pub mod flag {
    /// The UI changed this frame. Unset in the spike: the host rasterizes every frame.
    pub const UI_DIRTY: u16 = 1;
    /// A lifecycle event happened since the previous frame record.
    pub const LIFECYCLE: u16 = 1 << 1;
    /// The tick accumulator was clamped at the frame's tick cap and time was discarded, by this
    /// frame or by a callback the pacer skipped since the previous record (EN-34).
    pub const OVERLOAD_DISCARD: u16 = 1 << 2;
    /// `gpu_us` is valid. Never set in the spike.
    pub const GPU_TIMESTAMP: u16 = 1 << 3;
}
/// Indexes into `FrameRecord::phase_us` (spikes.md §3.6). Input sampling, acquire and present are
/// not separable in the current frame loop and stay 0.
pub mod slot {
    pub const INPUT: usize = 0;
    pub const TICKS: usize = 1;
    pub const WORLD_VALIDATION: usize = 2;
    pub const RESTORE_VALIDATION: usize = 3;
    pub const PRESENTATION: usize = 4;
    pub const SYSTEMS: usize = 5;
    pub const UI_RASTER: usize = 6;
    pub const OVERLAY_UPLOAD: usize = 7;
    pub const RENDER: usize = 8;
    pub const ACQUIRE: usize = 9;
    pub const PRESENT: usize = 10;
}

/// One frame, 64 bytes little-endian (spikes.md §3.6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameRecord {
    /// Frame start, ns since the run started.
    pub start_ns: u64,
    /// Start-to-start time to the previous frame, µs; 0 when there is no previous frame.
    pub interval_us: u32,
    pub ticks: u16,
    pub flags: u16,
    pub phase_us: [u32; 11],
    pub gpu_us: u32,
}
impl FrameRecord {
    pub fn to_le_bytes(&self) -> [u8; FRAME_RECORD_BYTES] {
        let mut out = [0u8; FRAME_RECORD_BYTES];
        out[0..8].copy_from_slice(&self.start_ns.to_le_bytes());
        out[8..12].copy_from_slice(&self.interval_us.to_le_bytes());
        out[12..14].copy_from_slice(&self.ticks.to_le_bytes());
        out[14..16].copy_from_slice(&self.flags.to_le_bytes());
        for (i, value) in self.phase_us.iter().enumerate() {
            out[16 + i * 4..20 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        out[60..64].copy_from_slice(&self.gpu_us.to_le_bytes());
        out
    }
    pub fn from_le_bytes(bytes: &[u8; FRAME_RECORD_BYTES]) -> Self {
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let mut phase_us = [0u32; 11];
        for (i, value) in phase_us.iter_mut().enumerate() {
            *value = u32_at(16 + i * 4);
        }
        Self {
            start_ns: u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
            interval_us: u32_at(8),
            ticks: u16::from_le_bytes(bytes[12..14].try_into().unwrap()),
            flags: u16::from_le_bytes(bytes[14..16].try_into().unwrap()),
            phase_us,
            gpu_us: u32_at(60),
        }
    }
}

/// The newest `RING_FRAMES` records.
#[derive(Debug)]
pub struct FrameRing {
    records: Vec<FrameRecord>,
    next: usize,
}
impl FrameRing {
    pub fn new() -> Self {
        Self {
            records: Vec::with_capacity(RING_FRAMES),
            next: 0,
        }
    }
    pub fn push(&mut self, record: FrameRecord) {
        if self.records.len() < RING_FRAMES {
            self.records.push(record);
        } else {
            self.records[self.next] = record;
            self.next = (self.next + 1) % RING_FRAMES;
        }
    }
    pub fn len(&self) -> usize {
        self.records.len()
    }
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
    /// Oldest to newest.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.records.len() * FRAME_RECORD_BYTES);
        let (older, newer) = self.records.split_at(self.next);
        for record in newer.iter().chain(older) {
            out.extend_from_slice(&record.to_le_bytes());
        }
        out
    }
}
impl Default for FrameRing {
    fn default() -> Self {
        Self::new()
    }
}
