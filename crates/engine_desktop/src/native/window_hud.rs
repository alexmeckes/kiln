//! Host-only F3 diagnostics HUD (frame/tick telemetry, sparkline, co-op and hot-reload status).
use super::*;

pub(super) const PERF_HISTORY_LEN: usize = 120;
/// Compact sparkline bar count rendered on the F3 HUD (newest frames from the 120-frame ring).
pub(super) const PERF_SPARKLINE_LEN: usize = 60;
pub(super) const PERF_SPARKLINE_MAX_MS: f32 = 50.0;
pub(super) const PERF_SPARKLINE_GREEN: [u8; 4] = [72, 224, 120, 255];
pub(super) const PERF_SPARKLINE_YELLOW: [u8; 4] = [245, 205, 65, 255];
pub(super) const PERF_SPARKLINE_RED: [u8; 4] = [240, 82, 82, 255];
pub(super) const PERF_SPARKLINE_REF_LINE: [u8; 4] = [70, 140, 175, 220];

/// Zero-allocation frame-time summary computed from the rolling 120-frame ring buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub(super) struct FrameTimePercentiles {
    pub(super) samples: usize,
    pub(super) avg_ms: f32,
    pub(super) p50_ms: f32,
    pub(super) p95_ms: f32,
    pub(super) p99_ms: f32,
    pub(super) fps_avg: f32,
    pub(super) fps_1pct_low: f32,
}

fn nearest_rank(sorted: &[f32], percentile: f64) -> f32 {
    let rank = ((percentile / 100.0) * (sorted.len() as f64))
        .ceil()
        .max(1.0) as usize;
    sorted[(rank - 1).min(sorted.len() - 1)]
}

/// Compact 3–4 char present-mode badge for the F3 diagnostics HUD.
pub(super) fn present_mode_short_tag(label: &str) -> &'static str {
    match label {
        "mailbox" => "MBX",
        "immediate" => "IMM",
        "fifo" => "FIFO",
        "fifo_relaxed" => "FIFR",
        _ => "AUTO",
    }
}

/// Structured JSON payload for `frame_time_stats` in native `--report` output.
pub(super) fn frame_time_stats_json(perf: &PerfOverlay, present_mode: Option<&str>) -> Value {
    let stats = perf.percentiles();
    let gpu = perf.gpu_stats;
    json!({
        "samples": stats.samples,
        "avg_ms": stats.avg_ms,
        "p50_ms": stats.p50_ms,
        "p95_ms": stats.p95_ms,
        "p99_ms": stats.p99_ms,
        "fps_avg": stats.fps_avg,
        "fps_1pct_low": stats.fps_1pct_low,
        "present_mode": present_mode,
        "gpu_timings": gpu.pass_timings,
        "gpu_frame_stats": gpu,
    })
}

/// Host-only performance overlay telemetry. Never enters simulation state or checkpoints.
pub(super) struct PerfOverlay {
    pub(super) enabled: bool,
    pub(super) last_draw: Option<Instant>,
    pub(super) frame_ms: f64,
    pub(super) tick_ms: f64,
    pub(super) history_ms: [f32; PERF_HISTORY_LEN],
    pub(super) history_head: usize,
    pub(super) history_len: usize,
    pub(super) gpu_stats: engine_render::gpu_profiler::GpuFrameStats,
}

impl Default for PerfOverlay {
    fn default() -> Self {
        Self {
            enabled: false,
            last_draw: None,
            frame_ms: 0.0,
            tick_ms: 0.0,
            history_ms: [0.0; PERF_HISTORY_LEN],
            history_head: 0,
            history_len: 0,
            gpu_stats: engine_render::gpu_profiler::GpuFrameStats::default(),
        }
    }
}

impl PerfOverlay {
    pub(super) fn toggle(&mut self) {
        self.enabled = !self.enabled;
        self.last_draw = None;
    }

    pub(super) fn record_frame_ms(&mut self, dt_ms: f64) {
        if dt_ms.is_finite() && dt_ms > 0.0 && dt_ms < 5000.0 {
            self.frame_ms = if self.frame_ms == 0.0 {
                dt_ms
            } else {
                self.frame_ms * 0.8 + dt_ms * 0.2
            };
            self.history_ms[self.history_head] = dt_ms as f32;
            self.history_head = (self.history_head + 1) % PERF_HISTORY_LEN;
            self.history_len = (self.history_len + 1).min(PERF_HISTORY_LEN);
        }
    }

    /// Record a presented frame timestamp into the 120-frame rolling ring buffer
    /// even when the visual F3 HUD is hidden (zero heap allocation), so toggling
    /// F3 or exporting `--report` always has live P50/P95/P99 & 1% low telemetry.
    pub(super) fn observe_presented_frame(&mut self, now: Instant) -> Option<f64> {
        let dt_ms = self
            .last_draw
            .map(|previous| now.duration_since(previous).as_secs_f64() * 1000.0);
        if let Some(ms) = dt_ms {
            self.record_frame_ms(ms);
        }
        self.last_draw = Some(now);
        dt_ms
    }

    /// Record latest per-frame GPU pass timings & draw stats with zero heap
    /// allocations (kept live even when the visual F3 HUD is hidden so `--report`
    /// and instant F3 toggles always reflect current GPU timings).
    pub(super) fn observe_gpu_stats(&mut self, stats: engine_render::gpu_profiler::GpuFrameStats) {
        self.gpu_stats = stats;
    }

    #[cfg(test)]
    pub(super) fn observe_frame(&mut self, now: Instant) {
        if !self.enabled {
            self.last_draw = None;
            return;
        }
        self.observe_presented_frame(now);
    }

    pub(super) fn observe_tick(&mut self, elapsed_ms: f64) {
        if !self.enabled {
            return;
        }
        if elapsed_ms.is_finite() && elapsed_ms >= 0.0 {
            self.tick_ms = if self.tick_ms == 0.0 {
                elapsed_ms
            } else {
                self.tick_ms * 0.8 + elapsed_ms * 0.2
            };
        }
    }

    pub(super) fn history_samples(&self) -> impl Iterator<Item = f32> + '_ {
        let start = (self.history_head + PERF_HISTORY_LEN - self.history_len) % PERF_HISTORY_LEN;
        (0..self.history_len).map(move |i| self.history_ms[(start + i) % PERF_HISTORY_LEN])
    }

    /// Zero-allocation stack-sorted frame-time percentiles and 1% low FPS over
    /// the rolling 120-frame window.
    pub(super) fn percentiles(&self) -> FrameTimePercentiles {
        let count = self.history_len;
        if count == 0 {
            return FrameTimePercentiles::default();
        }
        let mut sorted = [0.0f32; PERF_HISTORY_LEN];
        let mut sum_ms = 0.0_f64;
        for (dst, sample) in sorted[..count].iter_mut().zip(self.history_samples()) {
            *dst = sample;
            sum_ms += f64::from(sample);
        }
        sorted[..count].sort_unstable_by(f32::total_cmp);

        let avg_ms = (sum_ms / count as f64) as f32;
        let p50_ms = nearest_rank(&sorted[..count], 50.0);
        let p95_ms = nearest_rank(&sorted[..count], 95.0);
        let p99_ms = nearest_rank(&sorted[..count], 99.0);

        // Industry-standard 1% low: average frame time of the slowest 1% frames (at least 1).
        let slow_count = ((count as f64) * 0.01).ceil().max(1.0) as usize;
        let slow_slice = &sorted[count - slow_count..count];
        let slow_avg_ms =
            slow_slice.iter().map(|&v| f64::from(v)).sum::<f64>() / slow_slice.len() as f64;
        let fps_avg = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };
        let fps_1pct_low = if slow_avg_ms > 0.0 {
            (1000.0 / slow_avg_ms) as f32
        } else {
            0.0
        };
        FrameTimePercentiles {
            samples: count,
            avg_ms,
            p50_ms,
            p95_ms,
            p99_ms,
            fps_avg,
            fps_1pct_low,
        }
    }

    pub(super) fn fps(&self) -> f64 {
        if self.frame_ms > 0.0 {
            1000.0 / self.frame_ms
        } else {
            0.0
        }
    }
}

/// 5x7 monochrome ASCII bitmap glyph (MSB-first in bits 4..0) for the host-only debug HUD.
fn glyph_5x7(ch: u8) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        b'0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        b'1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        b'3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        b'4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        b'5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        b'6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        b'7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        b'8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        b'9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        b'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        b'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        b'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        b'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        b'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        b'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        b'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        b'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        b'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        b'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        b'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        b'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        b'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        b'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        b'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        b'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        b'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        b'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        b'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        b'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        b'_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        b':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        b'-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        b'=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        b'%' => [0x19, 0x19, 0x02, 0x04, 0x08, 0x13, 0x13],
        b'/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        b'(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        b')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        b'|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        b'[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        b']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        b',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        b'*' => [0x00, 0x15, 0x0E, 0x1F, 0x0E, 0x15, 0x00],
        b'#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        b'!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        b'?' => [0x0E, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
        b'<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        b'>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        b'^' => [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00],
        b'~' => [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00],
        _ => [0x00; 7],
    }
}

/// Write compact simulation tick-timing and dirty-write telemetry for the host F3
/// diagnostics HUD into `out` without allocating once `out` has sufficient capacity.
pub(super) fn write_tick_timing_hud_line(
    out: &mut String,
    summary: &engine_core::TickTimingSummary,
) {
    use std::fmt::Write as _;
    out.clear();
    let p50_ms = f64::from(summary.p50_total_us) / 1000.0;
    let p95_ms = f64::from(summary.p95_total_us) / 1000.0;
    let dirty_e = summary.mean_dirty_entities.round().max(0.0) as u32;
    let dirty_c = summary.mean_dirty_components.round().max(0.0) as u32;
    let _ = write!(
        out,
        "SIM p50:{p50_ms:.1}ms p95:{p95_ms:.1}ms DIRTY:{dirty_e}e/{dirty_c}c"
    );
}

#[cfg(test)]
pub(super) fn format_tick_timing_hud_line(summary: &engine_core::TickTimingSummary) -> String {
    let mut out = String::with_capacity(48);
    write_tick_timing_hud_line(&mut out, summary);
    out
}

/// Write compact GPU pass timing, draw-call count, and optional Dynamic Resolution
/// Scaling (DRS) telemetry into `out` without allocating once `out` has sufficient
/// capacity. Returns `false` (leaving `out` empty) when `!stats.pass_timings.supported`
/// and `drs_scale` is invalid/none.
pub(super) fn write_gpu_frame_stats_hud_line(
    out: &mut String,
    stats: &engine_render::gpu_profiler::GpuFrameStats,
    drs_scale: Option<f32>,
) -> bool {
    out.clear();
    let timings = &stats.pass_timings;
    let valid_drs = drs_scale.filter(|s| s.is_finite() && *s > 0.0);
    if !timings.supported && valid_drs.is_none() {
        return false;
    }
    let clean_ms = |v: f32| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    use std::fmt::Write as _;
    if timings.supported {
        let total = clean_ms(timings.total_ms);
        let shd = clean_ms(timings.shadows_ms);
        let opq = clean_ms(timings.opaque_ms);
        let pst = clean_ms(timings.post_ms);
        let drw = stats.draw_calls;
        let _ = write!(
            out,
            "GPU: {total:.1}ms | SHD {shd:.1} | OPQ {opq:.1} | PST {pst:.1} | DRW {drw}"
        );
    }
    if let Some(scale) = valid_drs {
        if !out.is_empty() {
            out.push_str(" | ");
        }
        let _ = write!(out, "DRS {scale:.2}x");
    }
    true
}

/// Write compact GPU pass timing and optional Dynamic Resolution Scaling (DRS)
/// telemetry into `out` without allocating once `out` has sufficient capacity.
/// Returns `false` (leaving `out` empty) when `!timings.supported && drs_scale` is invalid/none.
#[cfg(test)]
pub(super) fn write_gpu_timing_hud_line(
    out: &mut String,
    timings: &engine_render::GpuPassTimings,
    drs_scale: Option<f32>,
) -> bool {
    let stats = engine_render::gpu_profiler::GpuFrameStats {
        pass_timings: *timings,
        ..Default::default()
    };
    write_gpu_frame_stats_hud_line(out, &stats, drs_scale)
}

/// Format compact GPU pass timing and optional Dynamic Resolution Scaling (DRS)
/// telemetry for the host F3 diagnostics HUD, e.g.
/// `GPU: 1.4ms | SHD 0.3 | OPQ 0.5 | PST 0.4 | DRW 12 | DRS 0.90x`.
/// Returns `None` when `!timings.supported && drs_scale.is_none()`.
#[cfg(test)]
pub(crate) fn format_gpu_timing_hud_line(
    timings: &engine_render::GpuPassTimings,
    drs_scale: Option<f32>,
) -> Option<String> {
    let mut out = String::with_capacity(96);
    write_gpu_timing_hud_line(&mut out, timings, drs_scale).then_some(out)
}

/// Format compact GPU frame stats (per-pass timings + draw count) and optional DRS scale.
#[cfg(test)]
pub(crate) fn format_gpu_frame_stats_hud_line(
    stats: &engine_render::gpu_profiler::GpuFrameStats,
    drs_scale: Option<f32>,
) -> Option<String> {
    let mut out = String::with_capacity(96);
    write_gpu_frame_stats_hud_line(&mut out, stats, drs_scale).then_some(out)
}

/// Write compact background async simulation telemetry for the host F3 diagnostics HUD
/// into `out` without allocating once `out` has sufficient capacity.
pub(super) fn write_async_sim_hud_line(out: &mut String, stats: &crate::native::AsyncSimStats) {
    use std::fmt::Write as _;
    out.clear();
    let _ = write!(
        out,
        "ASYNC T:{} PUB:{} DROP:{}",
        stats.ticks_stepped, stats.frames_published, stats.dropped_stale_frames
    );
}

#[cfg(test)]
pub(super) fn format_async_sim_hud_line(stats: &crate::native::AsyncSimStats) -> String {
    let mut out = String::with_capacity(48);
    write_async_sim_hud_line(&mut out, stats);
    out
}

/// Write compact live co-op telemetry for the host F3 diagnostics HUD into `out`
/// without allocating once `out` has sufficient capacity.
/// Uses `CoopStats` only, so private invitation tickets can never appear.
pub(super) fn write_coop_hud_line(out: &mut String, stats: &crate::native::CoopStats) {
    use std::fmt::Write as _;
    out.clear();
    out.push_str("COOP ");
    for ch in stats.peer.chars().take(12) {
        out.push(ch.to_ascii_uppercase());
    }
    let _ = write!(
        out,
        " S:{} P:{} R:{} L:{}",
        stats.server_tick, stats.predicted_tick, stats.reconciliations, stats.late_inputs
    );
    if stats.scene_reloads > 0 {
        let _ = write!(out, " reloads={}", stats.scene_reloads);
    }
}

/// Format compact live co-op telemetry for the host F3 diagnostics HUD.
/// Uses `CoopStats` only, so private invitation tickets can never appear.
#[cfg(test)]
pub(super) fn format_coop_hud_line(stats: &crate::native::CoopStats) -> String {
    let mut out = String::with_capacity(48);
    write_coop_hud_line(&mut out, stats);
    out
}

/// Write compact live UDP + rollback telemetry lines for the host F3 diagnostics HUD
/// into `line_a` and `line_b` without allocating once both buffers are warmed.
/// Uses `UdpCoopStats` only, so private invitation tickets can never appear.
pub(super) fn write_udp_coop_hud_lines(
    line_a: &mut String,
    line_b: &mut String,
    stats: &crate::native::UdpCoopStats,
) {
    use std::fmt::Write as _;
    line_a.clear();
    for ch in stats.transport.chars() {
        line_a.push(ch.to_ascii_uppercase());
    }
    line_a.push(' ');
    for ch in stats.peer.chars().take(10) {
        line_a.push(ch.to_ascii_uppercase());
    }
    let _ = write!(line_a, " T:{} C:", stats.current_tick);
    match stats.confirmed_tick {
        Some(tick) => {
            let _ = write!(line_a, "{tick}");
        }
        None => line_a.push('-'),
    }
    let _ = write!(
        line_a,
        " RB:{} RS:{}",
        stats.rollbacks, stats.resimulated_ticks
    );

    line_b.clear();
    let _ = write!(
        line_b,
        "PKT S:{} R:{} ",
        stats.packets_sent, stats.packets_received
    );
    match (&stats.last_error, stats.connected) {
        (Some(err), _) => {
            line_b.push_str("ERR:");
            let mut filtered = ['\0'; 14];
            let mut count = 0usize;
            for ch in err
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == ' ')
                .take(14)
            {
                filtered[count] = ch.to_ascii_uppercase();
                count += 1;
            }
            let start = filtered[..count]
                .iter()
                .position(|c| *c != ' ')
                .unwrap_or(count);
            let end = filtered[start..count]
                .iter()
                .rposition(|c| *c != ' ')
                .map_or(start, |i| start + i + 1);
            for &ch in &filtered[start..end] {
                line_b.push(ch);
            }
        }
        (None, true) => line_b.push_str("OK"),
        (None, false) => line_b.push_str("DISC"),
    }
}

/// Format compact live UDP + rollback telemetry lines for the host F3 diagnostics HUD.
/// Uses `UdpCoopStats` only, so private invitation tickets can never appear.
#[cfg(test)]
pub(super) fn format_udp_coop_hud_lines(stats: &crate::native::UdpCoopStats) -> [String; 2] {
    let mut line_a = String::with_capacity(48);
    let mut line_b = String::with_capacity(48);
    write_udp_coop_hud_lines(&mut line_a, &mut line_b, stats);
    [line_a, line_b]
}

/// Pre-computed F3 diagnostics HUD layout and reusable line scratch buffers so callers can
/// prepare and stamp either a full RGBA8 surface or a tight sub-rectangle with zero
/// steady-state heap allocations.
#[derive(Default)]
pub(super) struct PreparedPerfHud {
    lines: Vec<String>,
    line_count: usize,
    scale: u32,
    box_x: u32,
    box_y: u32,
    box_w: u32,
    box_h: u32,
    clipped_rect: Option<[u32; 4]>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct PerfHudStats<'a> {
    pub(super) frame: Option<engine_render::RenderFrameStats>,
    pub(super) gpu_stats: Option<engine_render::gpu_profiler::GpuFrameStats>,
    pub(super) gpu_timings: Option<engine_render::GpuPassTimings>,
    pub(super) drs_scale: Option<f32>,
    pub(super) tick_timing: Option<engine_core::TickTimingSummary>,
    pub(super) async_sim: Option<crate::native::AsyncSimStats>,
    pub(super) coop: Option<&'a crate::native::CoopStats>,
    pub(super) udp_coop: Option<&'a crate::native::UdpCoopStats>,
    pub(super) coop_camera: Option<&'static str>,
    pub(super) hot_reload: Option<&'a HotReloadStats>,
}

impl PreparedPerfHud {
    fn next_line_slot(&mut self) -> &mut String {
        let idx = self.line_count;
        self.line_count += 1;
        if idx == self.lines.len() {
            self.lines.push(String::with_capacity(96));
        }
        let slot = &mut self.lines[idx];
        slot.clear();
        slot
    }

    fn ensure_two_line_slots(&mut self) -> (&mut String, &mut String) {
        let idx_a = self.line_count;
        self.line_count += 2;
        while self.lines.len() < self.line_count {
            self.lines.push(String::with_capacity(96));
        }
        let (head, tail) = self.lines.split_at_mut(idx_a + 1);
        let a = &mut head[idx_a];
        let b = &mut tail[0];
        a.clear();
        b.clear();
        (a, b)
    }

    pub(super) fn active_lines(&self) -> &[String] {
        &self.lines[..self.line_count]
    }

    #[cfg(test)]
    pub(super) fn slot_buffers(&self) -> &[String] {
        &self.lines
    }

    pub(super) fn prepare_into(
        &mut self,
        size: [u32; 2],
        perf: &PerfOverlay,
        entities: usize,
        stats: PerfHudStats<'_>,
    ) -> bool {
        use std::fmt::Write as _;

        let PerfHudStats {
            frame: frame_stats,
            gpu_stats,
            gpu_timings,
            drs_scale,
            tick_timing,
            async_sim: async_sim_stats,
            coop: coop_stats,
            udp_coop: udp_coop_stats,
            coop_camera: coop_camera_tag,
            hot_reload: hot_reload_stats,
        } = stats;

        let [width, height] = size;
        self.line_count = 0;
        if width == 0 || height == 0 {
            self.clipped_rect = None;
            return false;
        }
        if self.lines.capacity() < 11 {
            self.lines.reserve(11 - self.lines.len());
        }
        let _ = write!(
            self.next_line_slot(),
            "FPS {:5.1}  FRAME {:5.2}MS",
            perf.fps(),
            perf.frame_ms
        );
        let pct = perf.percentiles();
        if let Some(stats) = frame_stats {
            let _ = write!(
                self.next_line_slot(),
                "P50 {:4.1} P95 {:4.1} 1% {:4.0} {}",
                pct.p50_ms,
                pct.p95_ms,
                pct.fps_1pct_low,
                present_mode_short_tag(stats.present_mode),
            );
        } else {
            let _ = write!(
                self.next_line_slot(),
                "P50 {:4.1} P95 {:4.1} 1% {:4.0}",
                pct.p50_ms,
                pct.p95_ms,
                pct.fps_1pct_low,
            );
        }
        let _ = write!(
            self.next_line_slot(),
            "TICK {:5.2}MS  ENT {:4}",
            perf.tick_ms,
            entities
        );
        if let Some(summary) = tick_timing
            && summary.sample_count > 0
        {
            write_tick_timing_hud_line(self.next_line_slot(), &summary);
        }
        if let Some(stats) = frame_stats {
            let mode = match stats.ui_upload_mode {
                engine_render::UiUploadMode::None => "NONE",
                engine_render::UiUploadMode::Skipped => "SKIP",
                engine_render::UiUploadMode::Partial => "PART",
                engine_render::UiUploadMode::Full => "FULL",
            };
            let line = self.next_line_slot();
            let _ = write!(
                line,
                "Q {:5} B {:3} UI {} {:4}K",
                stats.sprite_quads,
                stats.sprite_batches,
                mode,
                stats.ui_upload_bytes / 1024
            );
            if stats.culled_sprites > 0 {
                let _ = write!(line, " SC:{}", stats.culled_sprites);
            }
        }
        let gpu_line_stats = if let Some(gs) = gpu_stats {
            gs
        } else if let Some(gt) = gpu_timings {
            engine_render::gpu_profiler::GpuFrameStats {
                pass_timings: gt,
                ..Default::default()
            }
        } else if perf.gpu_stats.pass_timings.supported {
            perf.gpu_stats
        } else {
            engine_render::gpu_profiler::GpuFrameStats::default()
        };
        if gpu_line_stats.pass_timings.supported
            || drs_scale.is_some_and(|s| s.is_finite() && s > 0.0)
        {
            let slot = self.next_line_slot();
            let wrote = write_gpu_frame_stats_hud_line(slot, &gpu_line_stats, drs_scale);
            debug_assert!(wrote);
        }
        if let Some(async_sim) = async_sim_stats {
            write_async_sim_hud_line(self.next_line_slot(), &async_sim);
        }
        if let Some(coop) = coop_stats {
            let line = self.next_line_slot();
            write_coop_hud_line(line, coop);
            if let Some(cam_tag) = coop_camera_tag {
                let _ = write!(line, " cam={cam_tag}");
            }
        }
        if let Some(udp) = udp_coop_stats {
            let (line_a, line_b) = self.ensure_two_line_slots();
            write_udp_coop_hud_lines(line_a, line_b, udp);
            if let Some(cam_tag) = coop_camera_tag {
                let _ = write!(line_b, " cam={cam_tag}");
            }
        }
        if let Some(reload) = hot_reload_stats {
            write_hot_reload_hud_line(self.next_line_slot(), reload);
        }
        let scale: u32 = if width >= 1200 { 2 } else { 1 };
        let pad = 6 * scale;
        let char_w = 6 * scale;
        let line_h = 9 * scale;
        let bar_w = 2 * scale;
        let graph_w = (PERF_SPARKLINE_LEN as u32) * bar_w;
        let graph_h = 24 * scale;
        let graph_gap = 4 * scale;
        let active = self.active_lines();
        let max_chars = active.iter().map(String::len).max().unwrap_or(0) as u32;
        let text_h = line_h * active.len() as u32;
        let box_x = 8 * scale;
        let box_y = 8 * scale;
        let box_w = pad * 2 + (max_chars * char_w).max(graph_w);
        let box_h = pad * 2 + text_h + graph_gap + graph_h;
        let x1 = box_x.saturating_add(box_w).min(width);
        let y1 = box_y.saturating_add(box_h).min(height);
        self.scale = scale;
        self.box_x = box_x;
        self.box_y = box_y;
        self.box_w = box_w;
        self.box_h = box_h;
        self.clipped_rect = if box_x < x1 && box_y < y1 {
            Some([box_x, box_y, x1 - box_x, y1 - box_y])
        } else {
            None
        };
        true
    }

    #[cfg(test)]
    pub(super) fn prepare(
        size: [u32; 2],
        perf: &PerfOverlay,
        entities: usize,
        stats: PerfHudStats<'_>,
    ) -> Option<Self> {
        let mut hud = Self::default();
        hud.prepare_into(size, perf, entities, stats).then_some(hud)
    }

    pub(super) fn rect(&self) -> Option<[u32; 4]> {
        self.clipped_rect
    }

    /// Stamp this HUD into a packed RGBA8 buffer covering `region_rect` (`[rx, ry, rw, rh]`)
    /// inside a `full_size` overlay surface.
    pub(super) fn stamp_into_region(
        &self,
        region: &mut [u8],
        region_rect: [u32; 4],
        full_size: [u32; 2],
        perf: &PerfOverlay,
    ) {
        let [width, height] = full_size;
        let [rx, ry, rw, rh] = region_rect;
        if rw == 0
            || rh == 0
            || (rw as usize)
                .checked_mul(rh as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                != Some(region.len())
        {
            return;
        }
        let rx_end = rx.saturating_add(rw).min(width);
        let ry_end = ry.saturating_add(rh).min(height);
        let scale = self.scale;
        let pad = 6 * scale;
        let char_w = 6 * scale;
        let line_h = 9 * scale;
        let bar_w = 2 * scale;
        let graph_w = (PERF_SPARKLINE_LEN as u32) * bar_w;
        let graph_h = 24 * scale;
        let graph_gap = 4 * scale;
        let active = self.active_lines();
        let text_h = line_h * active.len() as u32;
        let box_x = self.box_x;
        let box_y = self.box_y;
        let box_w = self.box_w;
        let box_h = self.box_h;

        let fill_rect = |buf: &mut [u8], x0: u32, y0: u32, x1: u32, y1: u32, color: [u8; 4]| {
            let cx0 = x0.max(rx);
            let cy0 = y0.max(ry);
            let cx1 = x1.min(rx_end);
            let cy1 = y1.min(ry_end);
            if cx0 >= cx1 || cy0 >= cy1 {
                return;
            }
            let lx0 = (cx0 - rx) as usize;
            let lx1 = (cx1 - rx) as usize;
            let stride = rw as usize;
            let pixels = buf.as_chunks_mut::<4>().0;
            for y in cy0..cy1 {
                let row_base = (y - ry) as usize * stride;
                pixels[row_base + lx0..row_base + lx1].fill(color);
            }
        };

        // Panel background + 1px border via horizontal row span fills.
        const BORDER_COLOR: [u8; 4] = [90, 110, 130, 230];
        const BG_COLOR: [u8; 4] = [12, 16, 22, 210];
        let bx0 = box_x.max(rx);
        let bx1 = box_x.saturating_add(box_w).min(rx_end);
        let by0 = box_y.max(ry);
        let by1 = box_y.saturating_add(box_h).min(ry_end);
        if bx0 < bx1 && by0 < by1 {
            let box_right_edge = box_x + box_w - 1;
            let box_bottom_edge = box_y + box_h - 1;
            let has_left = bx0 == box_x;
            let has_right = bx1 - 1 == box_right_edge;
            let lx0 = (bx0 - rx) as usize;
            let lx1 = (bx1 - rx) as usize;
            let inner_lx0 = if has_left { (lx0 + 1).min(lx1) } else { lx0 };
            let inner_lx1 = if has_right {
                lx1.saturating_sub(1).max(inner_lx0)
            } else {
                lx1
            };
            let stride = rw as usize;
            let pixels = region.as_chunks_mut::<4>().0;
            for y in by0..by1 {
                let row_base = (y - ry) as usize * stride;
                if y == box_y || y == box_bottom_edge {
                    pixels[row_base + lx0..row_base + lx1].fill(BORDER_COLOR);
                } else {
                    if has_left {
                        pixels[row_base + lx0] = BORDER_COLOR;
                    }
                    if inner_lx0 < inner_lx1 {
                        pixels[row_base + inner_lx0..row_base + inner_lx1].fill(BG_COLOR);
                    }
                    if has_right {
                        pixels[row_base + lx1 - 1] = BORDER_COLOR;
                    }
                }
            }
        }
        for (row_index, text) in active.iter().enumerate() {
            let base_y = box_y + pad + (row_index as u32) * line_h;
            if base_y >= ry_end || base_y.saturating_add(7 * scale) <= ry {
                continue;
            }
            for (col_index, &ch) in text.as_bytes().iter().enumerate() {
                let base_x = box_x + pad + (col_index as u32) * char_w;
                if base_x >= rx_end || base_x.saturating_add(5 * scale) <= rx {
                    continue;
                }
                let glyph = glyph_5x7(ch);
                for (gy, &bits) in glyph.iter().enumerate() {
                    if bits == 0 {
                        continue;
                    }
                    let gy0 = base_y + (gy as u32) * scale;
                    let gy1 = gy0 + scale;
                    if gy0 >= ry_end || gy1 <= ry {
                        continue;
                    }
                    for gx in 0..5u32 {
                        if (bits & (1 << (4 - gx))) != 0 {
                            let gx0 = base_x + gx * scale;
                            fill_rect(region, gx0, gy0, gx0 + scale, gy1, [235, 248, 255, 255]);
                        }
                    }
                }
            }
        }
        // 60-frame color-coded frame-time sparkline (green <= 16.7ms, yellow <= 33.3ms, red > 33.3ms)
        // with a 16.7ms (60 Hz) horizontal reference line.
        let graph_x = box_x + pad;
        let graph_y = box_y + pad + text_h + graph_gap;
        let graph_bottom = graph_y + graph_h;
        fill_rect(
            region,
            graph_x,
            graph_y,
            graph_x.saturating_add(graph_w),
            graph_bottom,
            [6, 9, 14, 220],
        );
        let ref_offset = ((16.7_f32 / PERF_SPARKLINE_MAX_MS) * (graph_h.saturating_sub(1) as f32))
            .round() as u32;
        let ref_y = graph_bottom.saturating_sub(1 + ref_offset);
        for sy in 0..scale {
            let line_y = ref_y.saturating_sub(sy);
            if line_y >= graph_y && line_y < graph_bottom {
                fill_rect(
                    region,
                    graph_x,
                    line_y,
                    graph_x.saturating_add(graph_w),
                    line_y + 1,
                    PERF_SPARKLINE_REF_LINE,
                );
            }
        }
        let skip = perf.history_len.saturating_sub(PERF_SPARKLINE_LEN);
        let visible_len = perf.history_len.min(PERF_SPARKLINE_LEN);
        let slot_offset = PERF_SPARKLINE_LEN - visible_len;
        for (index, ms) in perf.history_samples().skip(skip).enumerate() {
            let bar_x = graph_x + ((slot_offset + index) as u32) * bar_w;
            let bar_h = ((ms / PERF_SPARKLINE_MAX_MS).clamp(0.0, 1.0) * (graph_h as f32))
                .round()
                .max(1.0) as u32;
            let color = if ms <= 16.7 {
                PERF_SPARKLINE_GREEN
            } else if ms <= 33.3 {
                PERF_SPARKLINE_YELLOW
            } else {
                PERF_SPARKLINE_RED
            };
            let bar_top = graph_bottom.saturating_sub(bar_h.min(graph_h));
            fill_rect(
                region,
                bar_x,
                bar_top,
                bar_x.saturating_add(bar_w),
                graph_bottom,
                color,
            );
        }
    }

    /// Emit compact [`engine_desktop_ui::GpuUiQuad`] instances for this F3 diagnostics HUD
    /// (panel + border + 5x7 bitmap-atlas text + color-coded 60-frame sparkline) so enabling
    /// F3 stays 100% on the fast GPU UI path without falling back to CPU software rasterization.
    pub(super) fn emit_gpu_quads(
        &self,
        viewport: [u32; 2],
        perf: &PerfOverlay,
        font_page: u32,
        out: &mut Vec<engine_desktop_ui::GpuUiQuad>,
    ) {
        out.clear();
        if self.clipped_rect.is_none() || viewport[0] == 0 || viewport[1] == 0 {
            return;
        }
        let clip = [0.0, 0.0, viewport[0] as f32, viewport[1] as f32];
        let rgba_f32 = |c: [u8; 4]| {
            [
                f32::from(c[0]) / 255.0,
                f32::from(c[1]) / 255.0,
                f32::from(c[2]) / 255.0,
                f32::from(c[3]) / 255.0,
            ]
        };
        let scale = self.scale;
        let pad = 6 * scale;
        let line_h = 9 * scale;
        let bar_w = 2 * scale;
        let graph_w = (PERF_SPARKLINE_LEN as u32) * bar_w;
        let graph_h = 24 * scale;
        let graph_gap = 4 * scale;
        let active = self.active_lines();
        let text_h = line_h * active.len() as u32;

        // Panel background + 1px border (matches CPU `BORDER_COLOR` & `BG_COLOR`).
        out.push(engine_desktop_ui::GpuUiQuad::rounded_box(
            [
                self.box_x as f32,
                self.box_y as f32,
                self.box_w as f32,
                self.box_h as f32,
            ],
            clip,
            rgba_f32([12, 16, 22, 210]),
            rgba_f32([90, 110, 130, 230]),
            0.0,
            1.0,
        ));

        // 5x7 monochrome ASCII text quads sampled nearest from the pre-baked 128x64 font atlas.
        let text_color = rgba_f32([235, 248, 255, 255]);
        for (row_index, text) in active.iter().enumerate() {
            let base_y = self.box_y + pad + (row_index as u32) * line_h;
            if base_y >= viewport[1] {
                break;
            }
            emit_bitmap_text_quads(
                text,
                (self.box_x + pad) as f32,
                base_y as f32,
                scale,
                text_color,
                clip,
                viewport,
                font_page,
                out,
            );
        }

        // 60-frame color-coded frame-time sparkline + 16.7ms reference line.
        let graph_x = self.box_x + pad;
        let graph_y = self.box_y + pad + text_h + graph_gap;
        let graph_bottom = graph_y + graph_h;
        out.push(engine_desktop_ui::GpuUiQuad::solid(
            [
                graph_x as f32,
                graph_y as f32,
                graph_w as f32,
                graph_h as f32,
            ],
            clip,
            rgba_f32([6, 9, 14, 220]),
        ));
        let ref_offset = ((16.7_f32 / PERF_SPARKLINE_MAX_MS) * (graph_h.saturating_sub(1) as f32))
            .round() as u32;
        let ref_y = graph_bottom.saturating_sub(1 + ref_offset);
        let ref_top = ref_y.saturating_sub(scale.saturating_sub(1)).max(graph_y);
        let ref_h = (ref_y + 1).min(graph_bottom).saturating_sub(ref_top);
        if ref_h > 0 {
            out.push(engine_desktop_ui::GpuUiQuad::solid(
                [graph_x as f32, ref_top as f32, graph_w as f32, ref_h as f32],
                clip,
                rgba_f32(PERF_SPARKLINE_REF_LINE),
            ));
        }
        let skip = perf.history_len.saturating_sub(PERF_SPARKLINE_LEN);
        let visible_len = perf.history_len.min(PERF_SPARKLINE_LEN);
        let slot_offset = PERF_SPARKLINE_LEN - visible_len;
        for (index, ms) in perf.history_samples().skip(skip).enumerate() {
            let bar_x = graph_x + ((slot_offset + index) as u32) * bar_w;
            let bar_h = ((ms / PERF_SPARKLINE_MAX_MS).clamp(0.0, 1.0) * (graph_h as f32))
                .round()
                .max(1.0) as u32;
            let color = if ms <= 16.7 {
                PERF_SPARKLINE_GREEN
            } else if ms <= 33.3 {
                PERF_SPARKLINE_YELLOW
            } else {
                PERF_SPARKLINE_RED
            };
            let clamped_h = bar_h.min(graph_h);
            let bar_top = graph_bottom.saturating_sub(clamped_h);
            out.push(engine_desktop_ui::GpuUiQuad::solid(
                [bar_x as f32, bar_top as f32, bar_w as f32, clamped_h as f32],
                clip,
                rgba_f32(color),
            ));
        }
    }
}

/// Emit 5x7 monochrome ASCII text quads sampled nearest from [`perf_hud_font_texture`]
/// bound at `font_page` (1-based external texture slot). Shared by the F3 diagnostics HUD
/// and the F4 live entity inspector / viewport gizmo overlay.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_bitmap_text_quads(
    text: &str,
    x: f32,
    y: f32,
    scale: u32,
    color: [f32; 4],
    clip: [f32; 4],
    viewport: [u32; 2],
    font_page: u32,
    out: &mut Vec<engine_desktop_ui::GpuUiQuad>,
) {
    if scale == 0 || viewport[0] == 0 || viewport[1] == 0 || !x.is_finite() || !y.is_finite() {
        return;
    }
    let vp_w = viewport[0] as f32;
    let vp_h = viewport[1] as f32;
    let glyph_w = (5 * scale) as f32;
    let glyph_h = (7 * scale) as f32;
    let char_w = (6 * scale) as f32;
    if y >= vp_h || y + glyph_h <= 0.0 {
        return;
    }
    const INV_ATLAS_X: f32 = 1.0 / 128.0;
    const INV_ATLAS_Y: f32 = 1.0 / 64.0;
    for (col_index, &ch) in text.as_bytes().iter().enumerate() {
        let upper = ch.to_ascii_uppercase();
        if upper <= b' ' || upper >= 127 {
            continue;
        }
        let base_x = x + (col_index as f32) * char_w;
        if base_x >= vp_w {
            break;
        }
        if base_x + glyph_w <= 0.0 {
            continue;
        }
        let cell = (upper - 32) as u32;
        let cell_x = (cell % 16) * 8;
        let cell_y = (cell / 16) * 8;
        let uv_rect = [
            cell_x as f32 * INV_ATLAS_X,
            cell_y as f32 * INV_ATLAS_Y,
            (cell_x + 5) as f32 * INV_ATLAS_X,
            (cell_y + 7) as f32 * INV_ATLAS_Y,
        ];
        out.push(engine_desktop_ui::GpuUiQuad::textured(
            [base_x, y, glyph_w, glyph_h],
            clip,
            color,
            uv_rect,
            font_page,
            false,
            false,
        ));
    }
}

/// Pre-baked 128x64 RGBA8 bitmap atlas of the 5x7 printable ASCII F3 HUD glyphs (`32..128`
/// in a 16x8 grid of 8x8 cells, including `|` for the GPU timing breakdown), built once per
/// process and cached on the GPU by [`gpu_ui::GpuUiRenderer`].
pub(super) fn perf_hud_font_texture() -> &'static engine_desktop_ui::GpuUiTextureEntry {
    static FONT_ATLAS: std::sync::OnceLock<engine_desktop_ui::GpuUiTextureEntry> =
        std::sync::OnceLock::new();
    FONT_ATLAS.get_or_init(|| {
        let mut rgba = vec![0u8; 128 * 64 * 4];
        for ch in 32u8..128u8 {
            let cell = (ch - 32) as usize;
            let cx = (cell % 16) * 8;
            let cy = (cell / 16) * 8;
            let glyph = glyph_5x7(ch);
            for (gy, &bits) in glyph.iter().enumerate() {
                for gx in 0..5usize {
                    if (bits & (1 << (4 - gx))) != 0 {
                        let off = ((cy + gy) * 128 + (cx + gx)) * 4;
                        rgba[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
                    }
                }
            }
        }
        engine_desktop_ui::GpuUiTextureEntry {
            id: "__kiln_perf_hud_font_5x7__".to_owned(),
            image: Arc::new(crate::native_ui::NativeUiImage {
                width: 128,
                height: 64,
                rgba,
            }),
        }
    })
}

/// Draw the opt-in host performance HUD directly into the RGBA8 UI overlay buffer.
/// Strictly presentation-only; safely clips to any surface size without panicking.
/// Returns the exact clipped bounding rectangle `[x, y, w, h]` stamped, if any.
#[cfg(test)]
pub(super) fn stamp_perf_overlay(
    rgba: &mut [u8],
    size: [u32; 2],
    perf: &PerfOverlay,
    entities: usize,
    stats: PerfHudStats<'_>,
) -> Option<[u32; 4]> {
    let [width, height] = size;
    if width == 0
        || height == 0
        || (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            != Some(rgba.len())
    {
        return None;
    }
    let hud = PreparedPerfHud::prepare(size, perf, entities, stats)?;
    hud.stamp_into_region(rgba, [0, 0, width, height], size, perf);
    hud.rect()
}
