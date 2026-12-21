//! Host-testable core of the lab telemetry and on-device frame profiler (SPK-2).
//!
//! `native/mobile/lab.rs` holds the device glue (request intake, lab directory, memory, thermal,
//! the `Lab` hook object); everything that can run on any host lives here so `cargo test -p
//! engine_desktop --features capture` covers it offline: `engine.lab-request@1` parsing and
//! validation, the 64-byte frame record and its 36,000-entry ring, the µs-resolution quantile
//! sketch, the `engine.lab-report@1` assembly from `TickProfile`s and frame records, and the atomic
//! writer. Timing never enters simulation state: nothing here touches an `Engine`, and the caller
//! passes every timestamp in (nanoseconds since the run started), so tests drive a fake clock.
//!
//! Report definitions (spikes.md §3.3, EN-34): frame intervals are start-to-start times of
//! consecutive **presented** frames. A callback the pacer or the host skips writes no record and
//! is no interval. The first `WARMUP_S` seconds after `interactive` are excluded from `frames.*`;
//! `phases_ms` cover every tick and frame of the run; `ticks.expected` is `round(60 * active_s)`
//! where `active_s` sums the elapsed time of every callback whose tick accumulator was running
//! (focused, devices admitted), skipped ones included, so a clamped accumulator shows up as
//! discards, not as missing time.

pub const REQUEST_FORMAT: &str = "engine.lab-request@1";
pub const REPORT_FORMAT: &str = "engine.lab-report@1";
pub const MAX_REQUEST_BYTES: usize = 8 * 1024;
pub const MAX_REPORT_BYTES: usize = 4 * 1024 * 1024;
/// The report's `error` is at most this many characters (`lab-report-1.json`, `error.maxLength`).
pub const MAX_ERROR_CHARS: usize = 1024;
/// A tape or scenario file named by a request (device-lab.md v1: 4,096 frames / 2 MiB).
pub const MAX_INPUT_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const RING_FRAMES: usize = 36_000;
pub const FRAME_RECORD_BYTES: usize = 64;
/// The pacer's Active rate with no quality-profile cap (60 fps). DL-PERF frame rows are judged on
/// `pacing: active` runs (docs/device-lab.md).
pub const TARGET_MS: f64 = 16.7;
pub const WARMUP_S: u64 = 10;
pub const STALL_US: u32 = 100_000;
/// 2 x `TARGET_MS`, in µs.
pub const OVER_2X_US: u32 = 33_400;
pub const CHECKPOINT_EVERY_TICKS: u64 = 600;
/// Histogram bin edges in µs; bin `i` is `[EDGES[i], EDGES[i + 1])` and the last bin is open.
pub const HISTOGRAM_EDGES_US: [u32; 12] = [
    0, 8_000, 12_000, 16_000, 17_000, 20_000, 25_000, 33_400, 50_000, 66_700, 100_000, 250_000,
];
const MAX_SERIES: usize = 7_200;
const MAX_LIFECYCLE: usize = 1_024;
const MAX_SAVES: usize = 1_024;
const MAX_TOUCH_SAMPLES: usize = 4_096;
const MAX_CHECKPOINTS: usize = 1_024;
const MAX_OVERLAYS: usize = 1_024;
const MAX_PENDING_TOUCHES: usize = 32;
/// A touch that no tick reflected within this long is dropped, not measured.
const TOUCH_EXPIRY_NS: u64 = 1_000_000_000;
const DT: f64 = 1. / engine_core::TICK_HZ as f64;
const PHASES: [&str; 7] = [
    "input_admission",
    "time_domains",
    "deferred_commands",
    "runtime_jobs",
    "world_validation",
    "restore_validation",
    "presentation",
];
const PHASE_WORLD_VALIDATION: usize = 4;
const PHASE_RESTORE_VALIDATION: usize = 5;
const PHASE_PRESENTATION: usize = 6;

mod io;
mod report;
mod request;
mod stats;

pub use io::{
    android_thermal_name, ios_thermal_name, next_sample_slot, parse_pss_kb, process_age_ms,
    simulation_identity, write_atomic, write_atomic_bytes, write_headless_full_report,
};
pub use report::{HostPhase, Lifecycle, OverlayEvent, ReportBuilder, ReportInfo, refusal_report};
pub use request::{
    FaultKind, LabFault, LabHost, LabMode, LabPacing, LabRequest, LabScenario, LabTrace,
    PRESENTATION_FAULT_KINDS, decode_base64url, sha256_file, verify_input_file,
};
pub(crate) use request::{check_relative, check_sha256};
pub use stats::{Distribution, FrameRecord, FrameRing, flag, slot};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_report;
