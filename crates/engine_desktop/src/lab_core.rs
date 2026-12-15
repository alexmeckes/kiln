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
use crate::Result;
use engine_core::{TickProfile, ValidationPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufWriter, Write},
    path::Path,
};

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

// ---------------------------------------------------------------------------------------------
// Request
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LabMode {
    Play,
    Soak,
    HeadlessProfile,
    Fault,
}
impl LabMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Soak => "soak",
            Self::HeadlessProfile => "headless_profile",
            Self::Fault => "fault",
        }
    }
}

/// The request's `pacing` (EN-34). `auto` is the app's own pacing; `active` holds the frame pacer
/// Active while the run records (`play` and `soak` only), through the same H17 activity hint a
/// game's `engine.presentation_activity@1` `active` hint uses.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LabPacing {
    #[default]
    Auto,
    Active,
}
impl LabPacing {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Active => "active",
        }
    }
}
fn is_auto_pacing(pacing: &LabPacing) -> bool {
    *pacing == LabPacing::Auto
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabTrace {
    /// sha256 of the tape file.
    pub tape: String,
    pub path: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabScenario {
    pub sha256: String,
    pub path: String,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabFault {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panic_after_s: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abort_after_s: Option<u32>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabHost {
    pub render_scale: f64,
}

/// `engine.lab-request@1` (device-lab.md v1 bounds plus the spike's `host`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabRequest {
    pub format: String,
    pub run_id: String,
    pub mode: LabMode,
    pub duration_s: u32,
    #[serde(default = "default_report_interval_ms")]
    pub report_interval_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<LabTrace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<LabScenario>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<LabFault>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<LabHost>,
    /// Validation policy of the measured runs of `headless_profile` (`docs/validation-policy.md`).
    /// Absent is `"full"`; the 1 to 600 bound is `ValidationPolicy`'s own deserialization check.
    #[serde(default, skip_serializing_if = "is_full_validation")]
    pub validation: ValidationPolicy,
    /// D1, lab builds only: kinds of package resource whose first loaded instance the mobile host
    /// fails on purpose (`presentation_faults`, BETA-E5). Only `play` and `soak` take it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_faults: Option<Vec<String>>,
    /// EN-34: `active` holds the pacer Active while the run records. Absent is `auto`, and an
    /// `auto` request serializes without the key.
    #[serde(default, skip_serializing_if = "is_auto_pacing")]
    pub pacing: LabPacing,
}
/// The resource kinds a lab request can inject a presentation fault for.
pub const PRESENTATION_FAULT_KINDS: [&str; 5] = [
    "mesh",
    "texture",
    "audio",
    "material_program",
    "instance_table",
];
fn is_full_validation(policy: &ValidationPolicy) -> bool {
    *policy == ValidationPolicy::Full
}
fn default_report_interval_ms() -> u32 {
    1_000
}

/// A fault the frame loop injects after `after_s` seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    Panic,
    Abort,
}

impl LabRequest {
    /// Parse and validate request JSON (at most 8 KiB, unknown fields rejected).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err("Lab request exceeds 8 KiB".into());
        }
        let request: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        request.validate()?;
        Ok(request)
    }
    /// Parse the unpadded base64url transport form (intent extra or environment variable).
    pub fn from_base64url(text: &str) -> Result<Self> {
        if text.len() > MAX_REQUEST_BYTES * 4 / 3 + 4 {
            return Err("Lab request exceeds 8 KiB".into());
        }
        Self::parse(&decode_base64url(text.trim())?)
    }
    pub fn validate(&self) -> Result<()> {
        if self.format != REQUEST_FORMAT {
            return Err(format!("Lab request format must be {REQUEST_FORMAT}"));
        }
        if !(1..=64).contains(&self.run_id.len())
            || !self
                .run_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("run_id must be 1 to 64 characters of [A-Za-z0-9_-]".into());
        }
        if !(1..=7_200).contains(&self.duration_s) {
            return Err("duration_s must be 1 to 7200".into());
        }
        if !(1_000..=60_000).contains(&self.report_interval_ms) {
            return Err("report_interval_ms must be 1000 to 60000".into());
        }
        if let Some(trace) = &self.trace {
            check_sha256(&trace.tape, "trace.tape")?;
            check_relative(&trace.path, "tapes", "trace.path")?;
            if self.mode == LabMode::HeadlessProfile {
                return Err("headless_profile takes its tape from the scenario file".into());
            }
        }
        match (&self.scenario, self.mode == LabMode::HeadlessProfile) {
            (Some(scenario), true) => {
                check_sha256(&scenario.sha256, "scenario.sha256")?;
                check_relative(&scenario.path, "scenarios", "scenario.path")?;
            }
            (None, true) => return Err("headless_profile requires a scenario".into()),
            (Some(_), false) => return Err("scenario is only valid in headless_profile".into()),
            (None, false) => {}
        }
        match (&self.fault, self.mode == LabMode::Fault) {
            (Some(fault), true) => {
                let seconds = match (fault.panic_after_s, fault.abort_after_s) {
                    (Some(s), None) | (None, Some(s)) => s,
                    _ => {
                        return Err(
                            "fault needs exactly one of panic_after_s, abort_after_s".into()
                        );
                    }
                };
                if !(1..=3_600).contains(&seconds) {
                    return Err("fault seconds must be 1 to 3600".into());
                }
            }
            (None, true) => return Err("fault mode requires a fault".into()),
            (Some(_), false) => return Err("fault is only valid in fault mode".into()),
            (None, false) => {}
        }
        if self.validation != ValidationPolicy::Full && self.mode != LabMode::HeadlessProfile {
            return Err("validation is only valid in headless_profile".into());
        }
        if let Some(kinds) = &self.presentation_faults {
            if !matches!(self.mode, LabMode::Play | LabMode::Soak) {
                return Err("presentation_faults is only valid in play and soak".into());
            }
            if !(1..=5).contains(&kinds.len()) {
                return Err("presentation_faults must list 1 to 5 kinds".into());
            }
            let mut seen = std::collections::BTreeSet::new();
            for kind in kinds {
                if !PRESENTATION_FAULT_KINDS.contains(&kind.as_str()) {
                    return Err(format!("presentation_faults: unknown kind {kind}"));
                }
                if !seen.insert(kind) {
                    return Err(format!("presentation_faults: duplicate kind {kind}"));
                }
            }
        }
        if self.pacing == LabPacing::Active && !matches!(self.mode, LabMode::Play | LabMode::Soak) {
            return Err("pacing is only valid in play and soak".into());
        }
        if let Some(host) = &self.host
            && host.render_scale != 1.0
            && host.render_scale != 0.5
        {
            return Err("host.render_scale must be 1.0 or 0.5".into());
        }
        Ok(())
    }
    pub fn render_scale(&self) -> f64 {
        self.host.as_ref().map_or(1.0, |h| h.render_scale)
    }
    pub fn pacing(&self) -> LabPacing {
        self.pacing
    }
    /// Stand-in for a request that failed validation, so its refusal report still has a run id.
    pub fn refused(run_id: Option<&str>) -> Self {
        let usable = run_id.filter(|id| {
            (1..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
        Self {
            format: REQUEST_FORMAT.into(),
            run_id: usable.unwrap_or("invalid-request").into(),
            mode: LabMode::Play,
            duration_s: 1,
            report_interval_ms: default_report_interval_ms(),
            trace: None,
            scenario: None,
            fault: None,
            host: None,
            validation: ValidationPolicy::Full,
            presentation_faults: None,
            pacing: LabPacing::Auto,
        }
    }
    /// The injected fault and its delay in seconds, if any.
    pub fn fault_plan(&self) -> Option<(FaultKind, u32)> {
        let fault = self.fault.as_ref()?;
        match (fault.panic_after_s, fault.abort_after_s) {
            (Some(s), _) => Some((FaultKind::Panic, s)),
            (_, Some(s)) => Some((FaultKind::Abort, s)),
            _ => None,
        }
    }
}

pub(crate) fn check_sha256(value: &str, field: &str) -> Result<()> {
    if engine_model::is_lowercase_sha256(value) {
        Ok(())
    } else {
        Err(format!("{field} must be 64 lowercase hex digits"))
    }
}
/// `<directory>/<name>.json` with `name` 1 to 64 characters of `[A-Za-z0-9_-]`.
pub(crate) fn check_relative(path: &str, directory: &str, field: &str) -> Result<()> {
    let name = path
        .strip_prefix(directory)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|rest| rest.strip_suffix(".json"));
    match name {
        Some(name)
            if (1..=64).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
        {
            Ok(())
        }
        _ => Err(format!("{field} must be {directory}/<name>.json")),
    }
}

/// Unpadded base64url (RFC 4648 section 5), canonical encodings only.
pub fn decode_base64url(text: &str) -> Result<Vec<u8>> {
    let invalid = || "Lab request is not unpadded base64url".to_string();
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut accumulator, mut bits) = (0u32, 0u32);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return Err(invalid()),
        } as u32;
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((accumulator >> bits) as u8);
            accumulator &= (1 << bits) - 1;
        }
    }
    if bits >= 6 || accumulator != 0 {
        return Err(invalid());
    }
    Ok(out)
}

/// Read a pushed tape or scenario and check its sha256 before anything uses it. The error is the
/// report's `error` code: `<what>_missing`, `<what>_too_large` or `<what>_sha256_mismatch`.
pub fn verify_input_file(dir: &Path, relative: &str, sha256: &str, what: &str) -> Result<Vec<u8>> {
    let path = dir.join(relative);
    let metadata = fs::symlink_metadata(&path).map_err(|_| format!("{what}_missing"))?;
    if !metadata.is_file() {
        return Err(format!("{what}_missing"));
    }
    if metadata.len() > MAX_INPUT_FILE_BYTES {
        return Err(format!("{what}_too_large"));
    }
    let bytes = fs::read(&path).map_err(|_| format!("{what}_missing"))?;
    if crate::digest(&bytes) != sha256 {
        return Err(format!("{what}_sha256_mismatch"));
    }
    Ok(bytes)
}

/// sha256 of a file, read in 64 KiB chunks: `build.binary_sha256` hashes a tens-of-MB library
/// while the run measures memory, so the file must never be held in memory whole.
pub fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            return Ok(format!("{:x}", hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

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
    fn total_ms(&self) -> f64 {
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

// ---------------------------------------------------------------------------------------------
// Report builder
// ---------------------------------------------------------------------------------------------

/// `host.*` timings the frame loop reports around its three device calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPhase {
    Ui,
    Upload,
    Render,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    Launched,
    FirstFrame,
    Interactive,
    Focused,
    Unfocused,
    Suspended,
    Resumed,
    SurfaceLost,
    SurfaceRestored,
    Fault,
    RunComplete,
}
impl Lifecycle {
    pub fn name(self) -> &'static str {
        match self {
            Self::Launched => "launched",
            Self::FirstFrame => "first_frame",
            Self::Interactive => "interactive",
            Self::Focused => "focused",
            Self::Unfocused => "unfocused",
            Self::Suspended => "suspended",
            Self::Resumed => "resumed",
            Self::SurfaceLost => "surface_lost",
            Self::SurfaceRestored => "surface_restored",
            Self::Fault => "fault",
            Self::RunComplete => "run_complete",
        }
    }
}
/// Events from `lab.overlay_proxy` (REL-1, REL-2), one show at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayEvent {
    Shown,
    Reward,
    Dismissed,
}

/// What the report says about the build and the device. All of it is evidence, never state.
#[derive(Clone, Debug, Default)]
pub struct ReportInfo {
    pub app_id: String,
    pub version: String,
    /// Store build number; `None` when the host cannot read it (the spike hosts cannot).
    pub build: Option<u64>,
    pub simulation_identity: String,
    pub binary_sha256: Option<String>,
    pub model: String,
    pub os: String,
    pub gpu: Option<String>,
    pub page_size: u32,
    /// `athermal`, `nsprocessinfo` or `none`.
    pub thermal_api: &'static str,
    /// `pss`, `rss` or `phys_footprint`.
    pub memory_kind: &'static str,
    pub render_scale_applied: bool,
    /// Process start to the start of the run, ms; `None` where the platform cannot say.
    pub process_age_ms: Option<f64>,
}

#[derive(Default)]
struct Frame {
    start_ns: u64,
    interval_ns: u64,
    elapsed_s: f64,
    acc_before: f64,
    /// The loop's tick accumulator cap in seconds (H7: `pacing.tick_cap(t) * DT`).
    cap_s: f64,
    ticks: u16,
    tick_us: u64,
    phase_us: [u64; 3],
    systems_us: u64,
    host_us: [u64; 3],
    host_timed: [bool; 3],
    flags: u16,
}
#[derive(Default)]
struct Overlay {
    t_ms: f64,
    dismissed_t_ms: Option<f64>,
    reward_callbacks: u32,
    frames_after_dismiss: u32,
}

/// The report of a refused request (spikes.md §3.1): complete, `error` the cause, a `fault` at
/// t=0 and no frame, so the run has no `frames.bin`.
pub fn refusal_report(request: &LabRequest, info: ReportInfo, code: &str) -> Value {
    let mut core = ReportBuilder::new(request, info);
    core.set_error(code.to_owned());
    core.add_lifecycle(0, Lifecycle::Launched, 0);
    core.add_lifecycle(0, Lifecycle::Fault, 0);
    core.build(true)
}

pub struct ReportBuilder {
    request: LabRequest,
    info: ReportInfo,
    ring: FrameRing,
    // frame timeline
    prev_start_ns: Option<u64>,
    cur: Option<Frame>,
    last_ns: u64,
    tick: u64,
    first_frame_pending: bool,
    lifecycle_since_frame: bool,
    interactive_ns: Option<u64>,
    // frames (after warm-up)
    interval: Distribution,
    histogram: [u64; 12],
    stalls: u64,
    over_2x: u64,
    /// Callbacks the pacer skipped after the warm-up (`frames.skipped`).
    skipped: u64,
    /// `OVERLOAD_DISCARD` of a skipped callback, carried to the next record.
    carry_flags: u16,
    // ticks
    ticks_completed: u64,
    active_ns: u64,
    overload_discards: u64,
    discarded_ms: f64,
    tick_total: Distribution,
    phases: [Distribution; 7],
    host: [Distribution; 4],
    // touch
    pending_touches: Vec<u64>,
    touch: Distribution,
    touch_samples: Vec<u32>,
    touch_seen: u64,
    touch_rng: u64,
    // series and logs
    t_s: Vec<f64>,
    memory_mb: Vec<Option<f64>>,
    thermal: Vec<Option<String>>,
    battery_pct: Vec<f64>,
    lifecycle: Vec<(f64, &'static str, u64)>,
    saves: Vec<Value>,
    overlays: Vec<Overlay>,
    checkpoints: Vec<(u64, String)>,
    headless: Option<Value>,
    error: Option<String>,
}

impl ReportBuilder {
    pub fn new(request: &LabRequest, info: ReportInfo) -> Self {
        Self {
            request: request.clone(),
            info,
            ring: FrameRing::new(),
            prev_start_ns: None,
            cur: None,
            last_ns: 0,
            tick: 0,
            first_frame_pending: true,
            lifecycle_since_frame: false,
            interactive_ns: None,
            interval: Distribution::default(),
            histogram: [0; 12],
            stalls: 0,
            over_2x: 0,
            skipped: 0,
            carry_flags: 0,
            ticks_completed: 0,
            active_ns: 0,
            overload_discards: 0,
            discarded_ms: 0.,
            tick_total: Distribution::default(),
            phases: Default::default(),
            host: Default::default(),
            pending_touches: Vec::new(),
            touch: Distribution::default(),
            touch_samples: Vec::new(),
            touch_seen: 0,
            touch_rng: 0x9E37_79B9_7F4A_7C15,
            t_s: Vec::new(),
            memory_mb: Vec::new(),
            thermal: Vec::new(),
            battery_pct: Vec::new(),
            lifecycle: Vec::new(),
            saves: Vec::new(),
            overlays: Vec::new(),
            checkpoints: Vec::new(),
            headless: None,
            error: None,
        }
    }
    pub fn request(&self) -> &LabRequest {
        &self.request
    }
    /// The `headless` object of a `headless_profile` run (spikes.md §3.5).
    pub fn set_headless(&mut self, headless: Value) {
        self.headless = Some(headless);
    }
    pub fn set_gpu(&mut self, adapter: String) {
        self.info.gpu = Some(adapter);
    }
    pub fn has_gpu(&self) -> bool {
        self.info.gpu.is_some()
    }
    pub fn set_binary_sha256(&mut self, sha256: String) {
        self.info.binary_sha256 = Some(sha256);
    }
    pub fn set_render_scale_applied(&mut self, applied: bool) {
        self.info.render_scale_applied = applied;
    }
    /// The first error wins, cut at a character boundary to what the report schema allows (a
    /// host fault message or a request parse message can be longer).
    pub fn set_error(&mut self, mut error: String) {
        if let Some((end, _)) = error.char_indices().nth(MAX_ERROR_CHARS) {
            error.truncate(end);
        }
        self.error.get_or_insert(error);
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    /// The simulation tick lifecycle events are stamped with.
    pub fn set_tick(&mut self, tick: u64) {
        self.tick = tick;
    }
    pub fn ticks_completed(&self) -> u64 {
        self.ticks_completed
    }
    pub fn frames_counted(&self) -> u64 {
        self.interval.count()
    }

    // -- frames ---------------------------------------------------------------------------

    /// Start of a frame callback. `elapsed_s` and `accumulator_s` are what the loop is about to
    /// add to and read from its tick accumulator. A callback that never reaches `frame_end` (the
    /// host skipped it: inactive, obscured, resources not ready) writes no record and does not
    /// move the interval origin, so every record's interval is the time since the previous
    /// record's start.
    pub fn frame_begin(&mut self, t_ns: u64, elapsed_s: f64, accumulator_s: f64) {
        self.settle();
        self.last_ns = self.last_ns.max(t_ns);
        let interval_ns = self
            .prev_start_ns
            .map_or(0, |previous| t_ns.saturating_sub(previous));
        if self.first_frame_pending {
            self.first_frame_pending = false;
            self.push_lifecycle(t_ns, Lifecycle::FirstFrame, self.tick);
        }
        self.cur = Some(Frame {
            start_ns: t_ns,
            interval_ns,
            elapsed_s,
            acc_before: accumulator_s,
            cap_s: 4. * DT,
            ..Frame::default()
        });
    }
    /// H7: the loop's accumulator cap for the current frame, in seconds. Without one (4 ticks) a
    /// frame keeps `frame_begin`'s cap; a no-op between frames.
    pub fn set_tick_cap(&mut self, cap_s: f64) {
        if let Some(frame) = &mut self.cur {
            frame.cap_s = cap_s;
        }
    }
    /// One tick's profile: `tick.total` and `phase.*`, and this frame's tick columns.
    pub fn add_profile(&mut self, profile: &TickProfile) {
        let valid = profile.clock_valid;
        if valid {
            self.tick_total.record_ms(profile.total_ms);
        }
        let mut systems_us = 0u64;
        for sample in &profile.systems {
            systems_us += us(sample.duration_ms);
        }
        let mut phase_us = [0u64; 3];
        for sample in &profile.phases {
            let Some(index) = PHASES.iter().position(|name| *name == sample.name) else {
                continue;
            };
            if valid {
                self.phases[index].record_ms(sample.duration_ms);
            }
            match index {
                PHASE_WORLD_VALIDATION => phase_us[0] += us(sample.duration_ms),
                PHASE_RESTORE_VALIDATION => phase_us[1] += us(sample.duration_ms),
                PHASE_PRESENTATION => phase_us[2] += us(sample.duration_ms),
                _ => {}
            }
        }
        if let Some(frame) = &mut self.cur {
            frame.tick_us += us(profile.total_ms);
            for (slot, value) in frame.phase_us.iter_mut().zip(phase_us) {
                *slot += value;
            }
            frame.systems_us += systems_us;
        }
    }
    /// One tick finished at `end_ns` (it started at `start_ns`). `reflects_input` is whether the
    /// sampled input carried a non-neutral action: such a tick completes every touch that arrived
    /// before it started.
    pub fn tick_done(&mut self, start_ns: u64, end_ns: u64, reflects_input: bool, ok: bool) {
        self.last_ns = self.last_ns.max(end_ns);
        if ok {
            self.ticks_completed += 1;
            if let Some(frame) = &mut self.cur {
                frame.ticks = frame.ticks.saturating_add(1);
            }
        }
        if self.pending_touches.is_empty() {
            return;
        }
        if !reflects_input || !ok {
            self.pending_touches
                .retain(|arrival| end_ns.saturating_sub(*arrival) <= TOUCH_EXPIRY_NS);
            return;
        }
        let mut keep = 0;
        let len = self.pending_touches.len();
        for idx in 0..len {
            let arrival = self.pending_touches[idx];
            if end_ns.saturating_sub(arrival) > TOUCH_EXPIRY_NS {
                continue;
            }
            if arrival <= start_ns {
                self.record_touch(end_ns - arrival);
            } else {
                self.pending_touches[keep] = arrival;
                keep += 1;
            }
        }
        self.pending_touches.truncate(keep);
    }
    pub fn add_host_time(&mut self, phase: HostPhase, ns: u64) {
        if let Some(frame) = &mut self.cur {
            frame.host_us[phase as usize] += ns / 1000;
            frame.host_timed[phase as usize] = true;
        }
    }
    /// End of a completed frame. `accumulator_s` is the loop's accumulator after it ran its ticks;
    /// it separates a frame that accumulated time but ran no tick from one that did not
    /// accumulate (unfocused, devices not admitted).
    pub fn frame_end(&mut self, t_ns: u64, accumulator_s: f64) {
        self.last_ns = self.last_ns.max(t_ns);
        let Some(mut frame) = self.cur.take() else {
            return;
        };
        self.prev_start_ns = Some(frame.start_ns);
        let running = Self::running(&frame, accumulator_s);
        self.account(&mut frame, running);
        frame.flags |= std::mem::take(&mut self.carry_flags);
        if self.lifecycle_since_frame {
            self.lifecycle_since_frame = false;
            frame.flags |= flag::LIFECYCLE;
        }
        if self.interactive_ns.is_none() {
            self.interactive_ns = Some(t_ns);
            self.push_lifecycle(t_ns, Lifecycle::Interactive, self.tick);
        }
        for ((distribution, value), timed) in self.host[..3]
            .iter_mut()
            .zip(frame.host_us)
            .zip(frame.host_timed)
        {
            if timed {
                distribution.record_us(value.min(u32::MAX as u64) as u32);
            }
        }
        let duration_us = t_ns.saturating_sub(frame.start_ns) / 1000;
        self.host[3].record_us(duration_us.min(u32::MAX as u64) as u32);
        let mut record = FrameRecord {
            start_ns: frame.start_ns,
            interval_us: (frame.interval_ns / 1000).min(u32::MAX as u64) as u32,
            ticks: frame.ticks,
            flags: frame.flags,
            ..FrameRecord::default()
        };
        let clamp = |value: u64| value.min(u32::MAX as u64) as u32;
        record.phase_us[slot::TICKS] = clamp(frame.tick_us);
        record.phase_us[slot::WORLD_VALIDATION] = clamp(frame.phase_us[0]);
        record.phase_us[slot::RESTORE_VALIDATION] = clamp(frame.phase_us[1]);
        record.phase_us[slot::PRESENTATION] = clamp(frame.phase_us[2]);
        record.phase_us[slot::SYSTEMS] = clamp(frame.systems_us);
        record.phase_us[slot::UI_RASTER] = clamp(frame.host_us[HostPhase::Ui as usize]);
        record.phase_us[slot::OVERLAY_UPLOAD] = clamp(frame.host_us[HostPhase::Upload as usize]);
        record.phase_us[slot::RENDER] = clamp(frame.host_us[HostPhase::Render as usize]);
        self.add_frame(&record);
        if let Some(overlay) = self.overlays.last_mut()
            && overlay.dismissed_t_ms.is_some()
        {
            overlay.frames_after_dismiss = overlay.frames_after_dismiss.saturating_add(1);
        }
    }
    /// End of a callback whose draw the pacer skipped (EN-34). Its time, ticks and any discard
    /// count like a presented frame's, but it writes no record and is no interval: the next
    /// record's interval still runs from the previous presented frame's start. A discard it made
    /// sets `OVERLOAD_DISCARD` on the next record.
    pub fn frame_skipped(&mut self, t_ns: u64, accumulator_s: f64) {
        self.last_ns = self.last_ns.max(t_ns);
        let Some(mut frame) = self.cur.take() else {
            return;
        };
        let running = Self::running(&frame, accumulator_s);
        self.account(&mut frame, running);
        self.carry_flags |= frame.flags & flag::OVERLOAD_DISCARD;
        if self
            .interactive_ns
            .is_some_and(|at| frame.start_ns >= at + WARMUP_S * 1_000_000_000)
        {
            self.skipped += 1;
        }
    }
    /// A frame that ran ticks, or whose accumulator holds exactly what it admitted (up to the
    /// cap), was focused with devices admitted.
    fn running(frame: &Frame, accumulator_s: f64) -> bool {
        frame.ticks > 0
            || (accumulator_s > 0.
                && accumulator_s == (frame.acc_before + frame.elapsed_s).min(frame.cap_s))
    }
    /// Store one frame record and, past the warm-up, count its interval.
    pub fn add_frame(&mut self, record: &FrameRecord) {
        self.ring.push(*record);
        let counted = record.interval_us > 0
            && self
                .interactive_ns
                .is_some_and(|at| record.start_ns >= at + WARMUP_S * 1_000_000_000);
        if !counted {
            return;
        }
        let interval = record.interval_us;
        self.interval.record_us(interval);
        let bin = HISTOGRAM_EDGES_US
            .partition_point(|&edge| edge <= interval)
            .saturating_sub(1);
        self.histogram[bin] += 1;
        self.stalls += (interval > STALL_US) as u64;
        self.over_2x += (interval > OVER_2X_US) as u64;
    }
    /// A frame that ran ticks but never reached `frame_end` still accumulated its time.
    fn settle(&mut self) {
        if let Some(mut frame) = self.cur.take()
            && frame.ticks > 0
        {
            self.account(&mut frame, true);
        }
    }
    fn account(&mut self, frame: &mut Frame, running: bool) {
        if !running {
            return;
        }
        self.active_ns += (frame.elapsed_s * 1e9) as u64;
        let discarded = frame.acc_before + frame.elapsed_s - frame.cap_s;
        if discarded > 1e-9 {
            self.overload_discards += 1;
            self.discarded_ms += discarded * 1000.;
            frame.flags |= flag::OVERLOAD_DISCARD;
        }
    }

    // -- touch, lifecycle, samples, logs ----------------------------------------------------

    /// A touch-down reached the host at `t_ns`.
    pub fn add_touch(&mut self, t_ns: u64) {
        self.last_ns = self.last_ns.max(t_ns);
        if self.pending_touches.len() >= MAX_PENDING_TOUCHES {
            self.pending_touches.remove(0);
        }
        self.pending_touches.push(t_ns);
    }
    fn record_touch(&mut self, ns: u64) {
        let us = (ns / 1000).min(u32::MAX as u64) as u32;
        self.touch.record_us(us);
        self.touch_seen += 1;
        if self.touch_samples.len() < MAX_TOUCH_SAMPLES {
            self.touch_samples.push(us);
        } else {
            // Algorithm R with a fixed splitmix64 stream: a uniform reservoir, reproducible.
            self.touch_rng = self.touch_rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.touch_rng;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            let slot = (z ^ (z >> 31)) % self.touch_seen;
            if (slot as usize) < MAX_TOUCH_SAMPLES {
                self.touch_samples[slot as usize] = us;
            }
        }
    }
    pub fn add_lifecycle(&mut self, t_ns: u64, event: Lifecycle, tick: u64) {
        self.last_ns = self.last_ns.max(t_ns);
        self.tick = tick;
        // Devices are rebuilt or lost, or focus changed (L3: INACTIVE renders one frame, then
        // stops): the next interval would span a frozen-time gap, and a held touch never survives
        // it. A focus change can arrive inside a frame (after `frame_begin`); that frame keeps its
        // record, so only the device events settle it.
        if matches!(
            event,
            Lifecycle::Suspended | Lifecycle::Resumed | Lifecycle::SurfaceLost
        ) {
            self.settle();
        }
        if matches!(
            event,
            Lifecycle::Suspended
                | Lifecycle::Resumed
                | Lifecycle::SurfaceLost
                | Lifecycle::Focused
                | Lifecycle::Unfocused
        ) {
            self.prev_start_ns = None;
            self.pending_touches.clear();
        }
        self.push_lifecycle(t_ns, event, tick);
        self.lifecycle_since_frame = true;
    }
    fn push_lifecycle(&mut self, t_ns: u64, event: Lifecycle, tick: u64) {
        // The last slot stays free for the events that end a run.
        let last = matches!(event, Lifecycle::Fault | Lifecycle::RunComplete);
        if self.lifecycle.len() + 1 < MAX_LIFECYCLE
            || (last && self.lifecycle.len() < MAX_LIFECYCLE)
        {
            self.lifecycle.push((t_ns as f64 / 1e6, event.name(), tick));
        }
    }
    /// A 1 Hz sample. `memory_mb` and `thermal` are `None` where the platform could not read them.
    pub fn add_sample(
        &mut self,
        t_s: f64,
        memory_mb: Option<f64>,
        thermal: Option<&str>,
        battery_pct: Option<f64>,
    ) {
        if self.t_s.len() >= MAX_SERIES {
            return;
        }
        self.t_s.push(t_s);
        self.memory_mb.push(memory_mb);
        if self.info.thermal_api != "none" {
            self.thermal.push(thermal.map(str::to_owned));
        }
        if let Some(level) = battery_pct {
            self.battery_pct.push(level);
        }
    }
    pub fn add_save(&mut self, t_ns: u64, kind: &str, bytes: Option<u64>, ms: f64, ok: bool) {
        if self.saves.len() < MAX_SAVES {
            self.saves.push(json!({
                "t_ms": r3(t_ns as f64 / 1e6), "kind": kind, "bytes": bytes,
                "ms": r3(ms), "result": if ok { "ok" } else { "error" },
            }));
        }
    }
    pub fn add_overlay(&mut self, t_ns: u64, event: OverlayEvent) {
        let t_ms = t_ns as f64 / 1e6;
        match event {
            OverlayEvent::Shown => {
                if self.overlays.len() < MAX_OVERLAYS {
                    self.overlays.push(Overlay {
                        t_ms,
                        ..Overlay::default()
                    });
                }
            }
            OverlayEvent::Reward => {
                if let Some(show) = self.overlays.last_mut() {
                    show.reward_callbacks = show.reward_callbacks.saturating_add(1);
                }
            }
            OverlayEvent::Dismissed => {
                if let Some(show) = self.overlays.last_mut() {
                    show.dismissed_t_ms.get_or_insert(t_ms);
                }
            }
        }
    }
    pub fn add_checkpoint(&mut self, tick: u64, hash: String) {
        if self.checkpoints.len() < MAX_CHECKPOINTS {
            self.checkpoints.push((tick, hash));
        }
    }

    // -- output ---------------------------------------------------------------------------

    /// `frames.bin`: the newest `RING_FRAMES` records, oldest first.
    pub fn frames_bin(&self) -> Vec<u8> {
        self.ring.to_bytes()
    }
    /// The `engine.lab-report@1` document. `complete` marks the run's last report.
    pub fn build(&self, complete: bool) -> Value {
        let active_s = r3(self.active_ns as f64 / 1e9);
        let expected = (60. * active_s).round() as u64;
        let tick_total_ms = self.tick_total.total_ms();
        let validation_ms = self.phases[PHASE_WORLD_VALIDATION].total_ms()
            + self.phases[PHASE_RESTORE_VALIDATION].total_ms();
        let mut phases = serde_json::Map::new();
        phases.insert("tick.total".into(), self.tick_total.stats_json());
        for (name, distribution) in PHASES.iter().zip(&self.phases) {
            phases.insert(format!("phase.{name}"), distribution.stats_json());
        }
        for (name, distribution) in ["host.ui", "host.upload", "host.render", "host.frame"]
            .iter()
            .zip(&self.host)
        {
            phases.insert((*name).into(), distribution.stats_json());
        }
        let count = self.interval.count();
        let ms = |us: u32| us as f64 / 1000.;
        let [interval_p50, interval_p95, interval_p99] =
            self.interval.nearest_ranks_us([50, 95, 99]);
        let [touch_p50, touch_p95] = self.touch.nearest_ranks_us([50, 95]);
        let lifecycle: Vec<Value> = self
            .lifecycle
            .iter()
            .map(|(t_ms, event, tick)| json!({"t_ms": r3(*t_ms), "event": event, "tick": tick}))
            .collect();
        let overlay: Vec<Value> = self
            .overlays
            .iter()
            .enumerate()
            .map(|(i, show)| {
                json!({
                    "show": i + 1, "t_ms": r3(show.t_ms),
                    "dismissed_t_ms": show.dismissed_t_ms.map(r3),
                    "reward_callbacks": show.reward_callbacks,
                    "frames_after_dismiss": show.frames_after_dismiss,
                })
            })
            .collect();
        json!({
            "format": REPORT_FORMAT,
            "run_id": self.request.run_id,
            "mode": self.request.mode.as_str(),
            "complete": complete,
            "error": self.error,
            "build": {
                "app_id": self.info.app_id, "version": self.info.version, "build": self.info.build,
                "simulation_identity": self.info.simulation_identity,
                "binary_sha256": self.info.binary_sha256, "lab": true,
            },
            "device": {
                "model": self.info.model, "os": self.info.os, "gpu": self.info.gpu,
                "page_size": self.info.page_size, "webview": null,
                "thermal_api": self.info.thermal_api,
            },
            "host": {
                "kind": "native", "render_scale": self.request.render_scale(),
                "render_scale_applied": self.info.render_scale_applied,
                "pacing": self.request.pacing().as_str(),
            },
            "clock": {
                "run_started_ms_since_process_start": self.info.process_age_ms.map(r1),
                "active_s": active_s,
                "elapsed_s": r3(self.last_ns as f64 / 1e9),
            },
            "frames": {
                "count": count,
                "interval_ms": {
                    "p50": ms(interval_p50),
                    "p95": ms(interval_p95),
                    "p99": ms(interval_p99),
                    "max": self.interval.max_ms(),
                },
                "histogram_ms": {
                    "edges": HISTOGRAM_EDGES_US.iter().map(|e| *e as f64 / 1000.).collect::<Vec<_>>(),
                    "counts": self.histogram,
                },
                "stalls_over_100ms": self.stalls,
                "share_over_2x_target": if count == 0 { 0. } else { self.over_2x as f64 / count as f64 },
                "target_ms": TARGET_MS,
                "warmup_excluded_s": WARMUP_S,
                "skipped": self.skipped,
            },
            "ticks": {
                "completed": self.ticks_completed,
                "expected": expected,
                "overload_discards": self.overload_discards,
                "discarded_ms": r3(self.discarded_ms),
            },
            "phases_ms": phases,
            "world_validation_share": if tick_total_ms > 0. { validation_ms / tick_total_ms } else { 0. },
            "series": {
                "t_s": self.t_s.iter().map(|t| r3(*t)).collect::<Vec<_>>(),
                "memory_mb": self.memory_mb.iter().map(|m| m.map(r3)).collect::<Vec<_>>(),
                "memory_kind": self.info.memory_kind,
                "thermal": self.thermal,
                "battery_pct": self.battery_pct,
            },
            "lifecycle": lifecycle,
            "saves": self.saves,
            "platform": [],
            "touch_to_tick_ms": {
                "count": self.touch.count(),
                "p50": ms(touch_p50),
                "p95": ms(touch_p95),
                "max": self.touch.max_ms(),
                "samples": self.touch_samples.iter().map(|s| ms(*s)).collect::<Vec<_>>(),
            },
            "overlay": overlay,
            "checkpoints": self.checkpoints.iter().map(|(tick, hash)| json!({"tick": tick, "hash": hash})).collect::<Vec<_>>(),
            "headless": self.headless,
        })
    }
}

fn us(ms: f64) -> u64 {
    if ms.is_finite() && ms > 0. {
        (ms * 1000.).round() as u64
    } else {
        0
    }
}
fn r1(value: f64) -> f64 {
    (value * 10.).round() / 10.
}
fn r3(value: f64) -> f64 {
    (value * 1000.).round() / 1000.
}

// ---------------------------------------------------------------------------------------------
// Atomic writer
// ---------------------------------------------------------------------------------------------

/// Write `dir/name` through `dir/name.tmp`: write, fsync, rename. A reader sees the old file or
/// the new one, never a partial file, and no `.tmp` is left behind.
fn write_atomic_with(
    dir: &Path,
    name: &str,
    write_fn: impl FnOnce(&mut fs::File) -> Result<()>,
) -> Result<()> {
    // The writer thread and the frame loop both write `report.json`: one temporary name, one writer.
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _writing = WRITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let temporary = dir.join(format!("{name}.tmp"));
    let written = (|| -> Result<()> {
        let mut file = fs::File::create(&temporary)
            .map_err(|error| format!("Cannot write {name}: {error}"))?;
        write_fn(&mut file)?;
        file.sync_all()
            .map_err(|error| format!("Cannot write {name}: {error}"))?;
        fs::rename(&temporary, dir.join(name))
            .map_err(|error| format!("Cannot write {name}: {error}"))
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    // Best effort: persist the rename itself.
    if let Ok(directory) = fs::File::open(dir) {
        let _ = directory.sync_all();
    }
    Ok(())
}

struct BoundedLabWriter<W> {
    inner: W,
    written: usize,
    limit: usize,
    exceeded: bool,
}

impl<W: Write> Write for BoundedLabWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written.saturating_add(buf.len()) > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::other("byte limit exceeded"));
        }
        let n = self.inner.write(buf)?;
        self.written += n;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

pub fn write_atomic_bytes(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    write_atomic_with(dir, name, |file| {
        file.write_all(bytes)
            .map_err(|error| format!("Cannot write {name}: {error}"))
    })
}
/// `dir/full-report.json` of a `headless_profile` run. A headless run has no host runtime to
/// report, so the full-state report is the run's own `headless` object. It is written before the
/// final `report.json`, so a puller that sees `complete: true` finds it (`check-lab-report.py`
/// requires it for every run that completed).
pub fn write_headless_full_report(dir: &Path, headless: &Value) -> Result<()> {
    #[derive(Serialize)]
    struct HeadlessFullReport<'a> {
        mode: &'static str,
        headless: &'a Value,
    }
    let payload = HeadlessFullReport {
        mode: "headless_profile",
        headless,
    };
    write_atomic_with(dir, "full-report.json", |file| {
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, &payload).map_err(|e| e.to_string())?;
        writer
            .flush()
            .map_err(|error| format!("Cannot write full-report.json: {error}"))
    })
}
/// `dir/report.json`, at most 4 MiB.
pub fn write_atomic(dir: &Path, report: &Value) -> Result<()> {
    write_atomic_with(dir, "report.json", |file| {
        let mut writer = BoundedLabWriter {
            inner: BufWriter::new(file),
            written: 0,
            limit: MAX_REPORT_BYTES,
            exceeded: false,
        };
        if let Err(error) = serde_json::to_writer(&mut writer, report) {
            return Err(if writer.exceeded {
                "Lab report exceeds 4 MiB".into()
            } else {
                error.to_string()
            });
        }
        writer.flush().map_err(|error| {
            if writer.exceeded {
                "Lab report exceeds 4 MiB".into()
            } else {
                format!("Cannot write report.json: {error}")
            }
        })
    })
}

// ---------------------------------------------------------------------------------------------
// Platform data parsers (the device glue reads the files and calls these)
// ---------------------------------------------------------------------------------------------

/// Total PSS in kB from `/proc/self/smaps_rollup`.
pub fn parse_pss_kb(smaps_rollup: &str) -> Option<u64> {
    smaps_rollup.lines().find_map(|line| {
        line.strip_prefix("Pss:")?
            .trim()
            .strip_suffix("kB")?
            .trim()
            .parse()
            .ok()
    })
}
/// Process age in ms from `/proc/self/stat` (field 22, start time in clock ticks since boot)
/// against `since_boot_s`, the `CLOCK_BOOTTIME` reading now (the clock `/proc/uptime` shows: app
/// processes may not read `/proc/uptime`, EI-141). The command name (field 2) may contain spaces
/// and parentheses.
pub fn process_age_ms(stat: &str, since_boot_s: f64, ticks_per_second: u64) -> Option<f64> {
    let after_command = &stat[stat.rfind(')')? + 1..];
    let start_ticks: u64 = after_command.split_whitespace().nth(19)?.parse().ok()?;
    let age = since_boot_s - start_ticks as f64 / ticks_per_second.max(1) as f64;
    (age >= 0.).then_some(age * 1000.)
}
/// `AThermal_getCurrentThermalStatus` value to the report's name.
pub fn android_thermal_name(status: i32) -> Option<&'static str> {
    Some(match status {
        0 => "none",
        1 => "light",
        2 => "moderate",
        3 => "severe",
        4 => "critical",
        5 => "emergency",
        6 => "shutdown",
        _ => return None,
    })
}
/// `NSProcessInfo.thermalState` value to the report's name.
pub fn ios_thermal_name(state: i64) -> Option<&'static str> {
    Some(match state {
        0 => "nominal",
        1 => "fair",
        2 => "serious",
        3 => "critical",
        _ => return None,
    })
}
/// The memory and thermal sampler's next slot, in whole seconds after the run's start: the first
/// one after `slot` (the slot just sampled) that is at least half a second after `now_s`, the
/// seconds since the start once that sample is taken. A sampler frozen with a backgrounded app
/// wakes past every slot it missed; it takes one sample on waking and resumes on the next whole
/// second, instead of one sample per missed second (EI-215). Samples are therefore at least
/// 0.5 s apart, so `series.t_s` strictly increases at the report's 1 ms precision.
pub fn next_sample_slot(slot: u64, now_s: f64) -> u64 {
    (slot + 1).max((now_s + 0.5).floor() as u64 + 1)
}
/// The simulation identity the export recorded, else the catalog revision, else `unknown`.
pub fn simulation_identity(manifest: &Value) -> String {
    manifest["application_build"]["identities"]["simulation"]
        .as_str()
        .or_else(|| manifest["game_module_bindings"]["catalog_revision"].as_str())
        .unwrap_or("unknown")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::InputState;
    use engine_runtime::Simulation;

    fn request(extra: Value) -> Vec<u8> {
        let mut value =
            json!({"format": REQUEST_FORMAT, "run_id": "r-1", "mode": "soak", "duration_s": 600});
        for (key, field) in extra.as_object().unwrap() {
            value[key] = field.clone();
        }
        serde_json::to_vec(&value).unwrap()
    }
    fn builder() -> ReportBuilder {
        let request = LabRequest::parse(&request(json!({}))).unwrap();
        let info = ReportInfo {
            app_id: "com.engine.mobilefixture".into(),
            version: "0.1.0".into(),
            thermal_api: "athermal",
            memory_kind: "pss",
            page_size: 4096,
            ..ReportInfo::default()
        };
        ReportBuilder::new(&request, info)
    }
    /// spikes.md §3.3 and §3.6: every `interval_us` is the start-to-start time to the previous
    /// record (nothing is subtracted from it), and only flag bits 0 to 3 exist.
    fn assert_start_to_start(frames: &[u8]) {
        let records: Vec<_> = frames
            .as_chunks::<FRAME_RECORD_BYTES>()
            .0
            .iter()
            .map(FrameRecord::from_le_bytes)
            .collect();
        for pair in records.windows(2) {
            if pair[1].interval_us > 0 {
                assert_eq!(
                    pair[1].interval_us as u64,
                    (pair[1].start_ns - pair[0].start_ns) / 1000,
                    "interval_us at {} ns",
                    pair[1].start_ns
                );
            }
        }
        assert!(records.iter().all(|record| record.flags & !0b1111 == 0));
    }
    /// Sixty-hertz frame records after a warm-up of `WARMUP_S`.
    fn after_warmup(builder: &mut ReportBuilder, intervals_us: &[u32]) {
        builder.add_lifecycle(0, Lifecycle::Interactive, 0);
        builder.interactive_ns = Some(0);
        let mut start = WARMUP_S * 1_000_000_000;
        for interval in intervals_us {
            builder.add_frame(&FrameRecord {
                start_ns: start,
                interval_us: *interval,
                ..FrameRecord::default()
            });
            start += *interval as u64 * 1000;
        }
    }

    #[test]
    fn presentation_faults_field() {
        let parse = |extra: Value| LabRequest::parse(&request(extra));
        let ok = parse(json!({"mode": "play", "presentation_faults": ["mesh", "audio"]})).unwrap();
        assert_eq!(
            ok.presentation_faults,
            Some(vec!["mesh".to_owned(), "audio".to_owned()])
        );
        assert!(
            parse(json!({"presentation_faults": ["instance_table"]})).is_ok(),
            "soak"
        );
        assert!(
            LabRequest::parse(&request(json!({})))
                .unwrap()
                .presentation_faults
                .is_none()
        );
        for bad in [
            json!(["font"]),
            json!(["mesh", "mesh"]),
            json!([]),
            json!([
                "mesh",
                "texture",
                "audio",
                "material_program",
                "instance_table",
                "mesh"
            ]),
        ] {
            assert!(parse(json!({"presentation_faults": bad})).is_err());
        }
        assert!(
            parse(json!({"mode": "fault", "fault": {"panic_after_s": 5}, "presentation_faults": ["mesh"]})).is_err()
        );
        let scenario = json!({"path": "scenarios/s.json", "sha256": "a".repeat(64)});
        assert!(
            parse(json!({"mode": "headless_profile", "scenario": scenario, "presentation_faults": ["mesh"]}))
                .is_err()
        );
    }

    #[test]
    fn headless_validation_field() {
        let scenario = json!({"path": "scenarios/s.json", "sha256": "a".repeat(64)});
        let headless = |validation: Option<Value>| {
            let mut extra = json!({"mode": "headless_profile", "scenario": scenario});
            if let Some(validation) = validation {
                extra["validation"] = validation;
            }
            LabRequest::parse(&request(extra))
        };
        assert_eq!(
            headless(None).unwrap().validation,
            ValidationPolicy::Full,
            "absent is Full"
        );
        assert_eq!(
            headless(Some(json!("full"))).unwrap().validation,
            ValidationPolicy::Full
        );
        assert_eq!(
            headless(Some(json!({"periodic": 300}))).unwrap().validation,
            ValidationPolicy::Periodic { every: 300 }
        );
        assert!(headless(Some(json!({"periodic": 0}))).is_err());
        assert!(headless(Some(json!({"periodic": 601}))).is_err());
        assert!(headless(Some(json!({"periodic": 5, "extra": 1}))).is_err());
        assert!(
            LabRequest::parse(&request(json!({"validation": {"periodic": 300}}))).is_err(),
            "refused in play and every other mode"
        );
        let full = headless(Some(json!({"periodic": 300}))).unwrap();
        assert_eq!(
            serde_json::to_value(&full).unwrap()["validation"],
            json!({"periodic": 300})
        );
        assert!(
            serde_json::to_value(headless(None).unwrap())
                .unwrap()
                .get("validation")
                .is_none()
        );
    }

    #[test]
    fn request_bounds_and_unknown_fields() {
        let good = LabRequest::parse(&request(json!({
            "report_interval_ms": 2000, "host": {"render_scale": 0.5},
            "trace": {"tape": "a".repeat(64), "path": "tapes/w64-soak.json"}
        })))
        .unwrap();
        assert_eq!(good.render_scale(), 0.5);
        assert_eq!(good.report_interval_ms, 2000);
        assert_eq!(
            LabRequest::parse(&request(json!({})))
                .unwrap()
                .report_interval_ms,
            1000
        );
        let bad = |extra: Value| LabRequest::parse(&request(extra)).is_err();
        assert!(bad(json!({"surprise": 1})), "unknown top-level field");
        assert!(
            bad(json!({"host": {"render_scale": 0.5, "extra": 1}})),
            "unknown nested field"
        );
        assert!(bad(json!({"format": "engine.lab-request@2"})));
        assert!(
            bad(json!({"run_id": ""}))
                && bad(json!({"run_id": "x".repeat(65)}))
                && bad(json!({"run_id": "a b"}))
        );
        assert!(bad(json!({"mode": "idle"})));
        assert!(bad(json!({"duration_s": 0})) && bad(json!({"duration_s": 7201})));
        assert!(
            bad(json!({"report_interval_ms": 999})) && bad(json!({"report_interval_ms": 60001}))
        );
        assert!(bad(json!({"host": {"render_scale": 0.75}})));
        assert!(
            bad(json!({"trace": {"tape": "A".repeat(64), "path": "tapes/a.json"}})),
            "sha256 is lowercase hex"
        );
        assert!(bad(
            json!({"trace": {"tape": "a".repeat(64), "path": "tapes/../a.json"}})
        ));
        assert!(
            bad(json!({"scenario": {"sha256": "a".repeat(64), "path": "scenarios/a.json"}})),
            "scenario outside headless_profile"
        );
        assert!(
            bad(json!({"fault": {"panic_after_s": 5}})),
            "fault outside fault mode"
        );
        assert!(bad(json!({"mode": "fault"})), "fault mode needs a fault");
        assert!(bad(
            json!({"mode": "fault", "fault": {"panic_after_s": 5, "abort_after_s": 5}})
        ));
        assert!(
            bad(json!({"mode": "fault", "fault": {"panic_after_s": 0}}))
                && bad(json!({"mode": "fault", "fault": {"abort_after_s": 3601}}))
        );
        assert!(
            bad(json!({"mode": "headless_profile"})),
            "headless_profile needs a scenario"
        );
        let fault = LabRequest::parse(&request(
            json!({"mode": "fault", "fault": {"abort_after_s": 7}}),
        ))
        .unwrap();
        assert_eq!(fault.fault_plan(), Some((FaultKind::Abort, 7)));
        let oversize = vec![b' '; MAX_REQUEST_BYTES + 1];
        assert!(LabRequest::parse(&oversize).is_err());
        // Transport: unpadded base64url of the JSON bytes.
        let bytes = request(json!({}));
        let encoded = encode_base64url(&bytes);
        assert_eq!(LabRequest::from_base64url(&encoded).unwrap().run_id, "r-1");
        assert!(LabRequest::from_base64url(&format!("{encoded}=")).is_err());
        assert!(LabRequest::from_base64url("not base64!").is_err());
    }
    fn encode_base64url(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
            for i in 0..=chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            }
        }
        out
    }

    #[test]
    fn frame_record_layout() {
        let record = FrameRecord {
            start_ns: 0x0102_0304_0506_0708,
            interval_us: 16_700,
            ticks: 2,
            flags: flag::OVERLOAD_DISCARD | flag::LIFECYCLE,
            phase_us: [10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
            gpu_us: 99,
        };
        let bytes = record.to_le_bytes();
        assert_eq!(bytes.len(), 64);
        assert_eq!(&bytes[0..8], &[8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 16_700);
        assert_eq!(u16::from_le_bytes(bytes[12..14].try_into().unwrap()), 2);
        assert_eq!(
            u16::from_le_bytes(bytes[14..16].try_into().unwrap()),
            0b0110
        );
        assert_eq!(
            u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            10,
            "input sampling"
        );
        assert_eq!(
            u32::from_le_bytes(bytes[56..60].try_into().unwrap()),
            20,
            "present"
        );
        assert_eq!(
            u32::from_le_bytes(bytes[60..64].try_into().unwrap()),
            99,
            "GPU"
        );
        assert_eq!(FrameRecord::from_le_bytes(&bytes), record);
        // The ring keeps the newest records, oldest first.
        let mut ring = FrameRing::new();
        for i in 0..(RING_FRAMES as u64 + 5) {
            ring.push(FrameRecord {
                start_ns: i,
                ..FrameRecord::default()
            });
        }
        let dump = ring.to_bytes();
        assert_eq!(dump.len(), RING_FRAMES * 64);
        assert_eq!(u64::from_le_bytes(dump[0..8].try_into().unwrap()), 5);
        assert_eq!(
            u64::from_le_bytes(dump[dump.len() - 64..dump.len() - 56].try_into().unwrap()),
            RING_FRAMES as u64 + 4
        );
    }

    #[test]
    fn histogram_and_nearest_rank_on_a_fixed_series() {
        let mut b = builder();
        // 1 ms .. 100 ms in 1 ms steps.
        after_warmup(&mut b, &(1..=100).map(|ms| ms * 1000).collect::<Vec<u32>>());
        let report = b.build(false);
        let frames = &report["frames"];
        assert_eq!(frames["count"], 100);
        assert_eq!(
            frames["interval_ms"],
            json!({"p50": 50.0, "p95": 95.0, "p99": 99.0, "max": 100.0})
        );
        assert_eq!(
            frames["histogram_ms"]["edges"],
            json!([
                0.0, 8.0, 12.0, 16.0, 17.0, 20.0, 25.0, 33.4, 50.0, 66.7, 100.0, 250.0
            ])
        );
        assert_eq!(
            frames["histogram_ms"]["counts"],
            json!([7, 4, 4, 1, 3, 5, 9, 16, 17, 33, 1, 0])
        );
        // The CLI definitions on an even count: median is the middle pair's mean.
        let mut d = Distribution::default();
        for ms in [1.0, 2.0, 3.0, 4.0] {
            d.record_ms(ms);
        }
        assert_eq!(
            d.stats_json(),
            json!({"count": 4, "total_ms": 10.0, "min_ms": 1.0, "median_ms": 2.5, "p95_ms": 4.0, "max_ms": 4.0})
        );
    }

    #[test]
    fn stalls_share_and_warmup() {
        let mut b = builder();
        b.add_lifecycle(0, Lifecycle::Interactive, 0);
        b.interactive_ns = Some(0);
        // Inside the warm-up: a 500 ms frame that must not count anywhere.
        b.add_frame(&FrameRecord {
            start_ns: 9_000_000_000,
            interval_us: 500_000,
            ..FrameRecord::default()
        });
        // After it: 2 stalls (101 ms, 250 ms), 1 interval at exactly 100 ms (not a stall), 33.4 ms (not over 2x), 34 ms (over), 16.7 ms x 5.
        let mut intervals = vec![101_000, 250_000, 100_000, 33_400, 34_000];
        intervals.extend([16_700; 5]);
        let mut start = WARMUP_S * 1_000_000_000;
        for interval in intervals {
            b.add_frame(&FrameRecord {
                start_ns: start,
                interval_us: interval,
                ..FrameRecord::default()
            });
            start += 1_000_000;
        }
        // A frame with no previous frame has no interval.
        b.add_frame(&FrameRecord {
            start_ns: start,
            interval_us: 0,
            ..FrameRecord::default()
        });
        let report = b.build(false);
        assert_eq!(report["frames"]["count"], 10);
        assert_eq!(report["frames"]["stalls_over_100ms"], 2);
        assert_eq!(
            report["frames"]["share_over_2x_target"], 0.4,
            "101, 250, 100 and 34 ms of 10"
        );
        assert_eq!(report["frames"]["interval_ms"]["max"], 250.0);
        assert_eq!(report["frames"]["warmup_excluded_s"], 10);
        assert_eq!(
            report["frames"]["histogram_ms"]["counts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c.as_u64().unwrap())
                .sum::<u64>(),
            10
        );
    }

    fn profile(total_ms: f64, world_ms: f64) -> TickProfile {
        TickProfile {
            tick_before: 0,
            tick_after: 1,
            total_ms,
            phases: vec![
                engine_core::ProfileSample {
                    name: "world_validation".into(),
                    duration_ms: world_ms,
                },
                engine_core::ProfileSample {
                    name: "restore_validation".into(),
                    duration_ms: world_ms / 2.,
                },
            ],
            systems: vec![engine_core::ProfileSample {
                name: "arena.move".into(),
                duration_ms: 0.25,
            }],
            fault: None,
            failed_phase: None,
            clock_valid: true,
            world_validation_stages: Vec::new(),
            restore_validators: Vec::new(),
        }
    }

    #[test]
    fn tick_accounting_expected_ticks_and_discards() {
        let mut b = builder();
        let ns = |s: f64| (s * 1e9) as u64;
        let mut t = 0.;
        // The first frame is not admitted: no accumulation, no tick.
        b.frame_begin(ns(t), DT, 0.);
        b.frame_end(ns(t + 0.001), 0.);
        // 120 admitted frames at exactly one tick each.
        for _ in 0..120 {
            t += DT;
            b.frame_begin(ns(t), DT, 0.);
            let start = ns(t) + 10;
            b.add_profile(&profile(0.4, 0.1));
            b.tick_done(start, start + 400_000, false, true);
            b.frame_end(ns(t) + 1_000_000, 0.);
        }
        // A frame that accumulates less than one tick: active time, no tick, no discard.
        t += 0.005;
        b.frame_begin(ns(t), 0.005, 0.);
        b.frame_end(ns(t) + 1_000, 0.005);
        // A 100 ms stall: the accumulator is clamped at 4 ticks and the rest is discarded.
        t += 0.1;
        b.frame_begin(ns(t), 0.1, 0.005);
        for _ in 0..4 {
            b.add_profile(&profile(0.4, 0.1));
            b.tick_done(ns(t), ns(t) + 400_000, false, true);
        }
        b.frame_end(ns(t) + 2_000_000, 0.);
        let report = b.build(false);
        let ticks = &report["ticks"];
        assert_eq!(ticks["completed"], 124);
        assert_eq!(ticks["overload_discards"], 1);
        let discarded = 0.005 + 0.1 - 4. * DT;
        assert_eq!(ticks["discarded_ms"], r3(discarded * 1000.));
        let active = 120. * DT + 0.005 + 0.1;
        assert_eq!(report["clock"]["active_s"], r3(active));
        assert_eq!(ticks["expected"], (60. * r3(active)).round() as u64);
        assert_eq!(report["phases_ms"]["tick.total"]["count"], 124);
        assert_eq!(
            report["phases_ms"]["phase.world_validation"]["total_ms"],
            12.4
        );
        let share = report["world_validation_share"].as_f64().unwrap();
        assert!((share - 0.375).abs() < 1e-9, "(0.1 + 0.05) / 0.4 = {share}");
        let frames = b.frames_bin();
        assert_start_to_start(&frames);
        let last = FrameRecord::from_le_bytes(frames[frames.len() - 64..].try_into().unwrap());
        assert_eq!(last.ticks, 4);
        assert_ne!(last.flags & flag::OVERLOAD_DISCARD, 0);
        assert_eq!(last.phase_us[slot::TICKS], 1600);
        assert_eq!(last.phase_us[slot::SYSTEMS], 1000);
    }

    /// EI-535: a callback the host skips (inactive, obscured) calls `frame_begin` and never
    /// `frame_end`; the next record's interval still runs from the previous record's start.
    #[test]
    fn skipped_callback_keeps_intervals_start_to_start() {
        let mut b = builder();
        b.frame_begin(1_000_000, DT, 0.);
        b.frame_end(1_500_000, 0.);
        b.frame_begin(60_000_000, DT, 0.); // skipped: no frame_end
        b.frame_begin(72_000_000, DT, 0.);
        b.frame_end(72_500_000, 0.);
        b.frame_begin(88_000_000, DT, 0.);
        b.frame_end(88_500_000, 0.);
        let frames = b.frames_bin();
        assert_start_to_start(&frames);
        let records: Vec<_> = frames
            .as_chunks::<FRAME_RECORD_BYTES>()
            .0
            .iter()
            .map(FrameRecord::from_le_bytes)
            .collect();
        let intervals: Vec<_> = records.iter().map(|r| r.interval_us).collect();
        assert_eq!(intervals, [0, 71_000, 16_000]);
    }

    /// L3: INACTIVE renders one frame, then skips callbacks until focus returns. The first record
    /// after the spell starts a new interval chain instead of counting the gap as a stall.
    #[test]
    fn inactive_spell_is_not_a_counted_interval() {
        let mut b = builder();
        b.interactive_ns = Some(0);
        let ms = |ms: f64| (ms * 1e6) as u64;
        let w = WARMUP_S * 1_000_000_000;
        for start in [w, w + ms(16.)] {
            b.frame_begin(start, DT, 0.);
            b.frame_end(start + ms(1.), 0.);
        }
        b.add_lifecycle(w + ms(20.), Lifecycle::Unfocused, 0);
        b.frame_begin(w + ms(32.), DT, 0.); // INACTIVE: the one frame
        b.frame_end(w + ms(33.), 0.);
        b.frame_begin(w + ms(48.), DT, 0.); // skipped: no frame_end
        b.add_lifecycle(w + ms(5000.), Lifecycle::Focused, 0);
        for start in [w + ms(5010.), w + ms(5026.)] {
            b.frame_begin(start, DT, 0.);
            b.frame_end(start + ms(1.), 0.);
        }
        let frames = b.frames_bin();
        assert_start_to_start(&frames);
        let intervals: Vec<_> = frames
            .as_chunks::<FRAME_RECORD_BYTES>()
            .0
            .iter()
            .map(|r| FrameRecord::from_le_bytes(r).interval_us)
            .collect();
        assert_eq!(intervals, [0, 16_000, 0, 0, 16_000]);
        assert_eq!((b.frames_counted(), b.stalls, b.over_2x), (2, 0, 0));
    }

    /// EI-836: a callback the pacer skips (MH-08's every-callback model runs H15 on it) is no
    /// frame. Here every second 60 Hz callback is skipped, as at Idle 30 on a 60 Hz panel: the
    /// records and intervals are the presented frames', while time, ticks and a discard made by a
    /// skipped callback still count.
    #[test]
    fn ei836_a_paced_skip_is_not_a_frame() {
        let mut b = builder();
        b.interactive_ns = Some(0);
        let w = WARMUP_S * 1_000_000_000;
        let overloaded = 41;
        for i in 0..120u64 {
            let start = w + i * 16_667_000;
            let acc_before = if i == overloaded { 3.5 * DT } else { 0. };
            b.frame_begin(start, DT, acc_before);
            b.add_profile(&profile(0.4, 0.1));
            b.tick_done(start + 10, start + 400_000, false, true);
            if i % 2 == 0 {
                b.add_host_time(HostPhase::Render, 2_000_000);
                b.frame_end(start + 3_000_000, 0.);
            } else {
                b.frame_skipped(start + 1_000_000, 0.);
            }
        }
        let frames = b.frames_bin();
        assert_eq!(frames.len(), 60 * FRAME_RECORD_BYTES);
        assert_start_to_start(&frames);
        let records: Vec<_> = frames
            .as_chunks::<FRAME_RECORD_BYTES>()
            .0
            .iter()
            .map(FrameRecord::from_le_bytes)
            .collect();
        for record in &records[1..] {
            assert!(
                matches!(record.interval_us, 33_333 | 33_334),
                "interval {} at {} ns",
                record.interval_us,
                record.start_ns
            );
        }
        assert!(records.iter().all(|r| r.phase_us[slot::RENDER] > 0));
        let report = b.build(false);
        let f = &report["frames"];
        assert_eq!(
            (f["count"].as_u64(), f["skipped"].as_u64()),
            (Some(59), Some(60))
        );
        assert_eq!(f["share_over_2x_target"], 0.);
        let ticks = &report["ticks"];
        assert_eq!(ticks["completed"], 120);
        let active_s = report["clock"]["active_s"].as_f64().unwrap();
        assert_eq!(active_s, r3(120. * DT));
        assert_eq!(ticks["expected"], (60. * active_s).round() as u64);
        assert_eq!(ticks["overload_discards"], 1);
        let flagged: Vec<_> = records
            .iter()
            .map(|r| r.flags & flag::OVERLOAD_DISCARD != 0)
            .collect();
        assert_eq!(flagged.iter().filter(|f| **f).count(), 1);
        // The overloaded skip is callback 41; the next record, the 22nd, is callback 42's.
        assert!(flagged[21]);
    }

    /// EI-836 part 3: H7 clamps at the pacer's tick cap (5 ticks at 20 fps), so the lab tests for
    /// a discard against the cap the frame reported, and 4 ticks without one.
    #[test]
    fn ei836_discards_use_the_frames_tick_cap() {
        let mut b = builder();
        let ms = |ms: u64| ms * 1_000_000;
        let frame = |b: &mut ReportBuilder, start: u64, elapsed: f64, cap: Option<f64>, ticks| {
            b.frame_begin(start, elapsed, 0.5 * DT);
            if let Some(cap) = cap {
                b.set_tick_cap(cap);
            }
            for _ in 0..ticks {
                b.add_profile(&profile(0.4, 0.1));
                b.tick_done(start, start + 400_000, false, true);
            }
            b.frame_end(start + ms(2), 0.);
        };
        // 4.5 ticks under a 5-tick cap: 4 ticks, nothing discarded.
        frame(&mut b, ms(100), 4. * DT, Some(5. * DT), 4);
        assert_eq!(b.overload_discards, 0);
        // 5.5 ticks under a 5-tick cap: half a tick discarded.
        frame(&mut b, ms(200), 5. * DT, Some(5. * DT), 5);
        assert_eq!(b.overload_discards, 1);
        assert!(
            (b.discarded_ms - 0.5 * DT * 1000.).abs() < 1e-9,
            "{}",
            b.discarded_ms
        );
        assert_eq!(b.build(false)["ticks"]["discarded_ms"], 8.333);
        // 4.5 ticks without a reported cap: the 4-tick cap, half a tick discarded.
        frame(&mut b, ms(300), 4. * DT, None, 4);
        assert_eq!(b.overload_discards, 2);
        let flags: Vec<_> = b
            .frames_bin()
            .as_chunks::<FRAME_RECORD_BYTES>()
            .0
            .iter()
            .map(|r| FrameRecord::from_le_bytes(r).flags & flag::OVERLOAD_DISCARD != 0)
            .collect();
        assert_eq!(flags, [false, true, true]);
    }

    /// EN-34's request field. Names no new item, so it compiles on main, where it fails: main
    /// refuses the unknown `pacing` field.
    #[test]
    fn ei836_request_pacing_field() {
        let parse = |extra: Value| LabRequest::parse(&request(extra));
        for mode in ["soak", "play"] {
            let parsed = parse(json!({"mode": mode, "pacing": "active"})).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap()["pacing"], "active");
        }
        for extra in [json!({"pacing": "auto"}), json!({})] {
            let parsed = parse(extra).unwrap();
            assert!(
                serde_json::to_value(&parsed)
                    .unwrap()
                    .get("pacing")
                    .is_none()
            );
        }
        let scenario = json!({"path": "scenarios/s.json", "sha256": "a".repeat(64)});
        for bad in [
            json!({"mode": "headless_profile", "scenario": scenario, "pacing": "active"}),
            json!({"mode": "fault", "fault": {"panic_after_s": 5}, "pacing": "active"}),
            json!({"pacing": "idle"}),
        ] {
            assert!(parse(bad.clone()).is_err(), "{bad}");
        }
        let active = parse(json!({"pacing": "active"})).unwrap();
        let report = ReportBuilder::new(&active, ReportInfo::default()).build(false);
        assert_eq!(
            (&report["host"]["pacing"], &report["frames"]["skipped"]),
            (&json!("active"), &json!(0))
        );
        let auto = parse(json!({})).unwrap();
        let report = ReportBuilder::new(&auto, ReportInfo::default()).build(false);
        assert_eq!(report["host"]["pacing"], "auto");
    }

    #[test]
    fn touch_latency_overlay_and_lifecycle() {
        let mut b = builder();
        b.frame_begin(1_000_000, DT, 0.);
        b.add_touch(1_100_000);
        // A tick that started before the touch arrived does not complete it.
        b.tick_done(1_000_000, 1_300_000, true, true);
        // The next tick reflects it: latency is touch arrival to tick end.
        b.tick_done(1_400_000, 1_900_000, true, true);
        b.frame_end(2_000_000, 0.);
        b.add_overlay(3_000_000, OverlayEvent::Shown);
        b.add_overlay(3_100_000, OverlayEvent::Reward);
        b.add_overlay(3_200_000, OverlayEvent::Dismissed);
        b.frame_begin(4_000_000, DT, 0.);
        b.frame_end(4_100_000, 0.);
        b.add_lifecycle(5_000_000, Lifecycle::Suspended, 7);
        b.add_lifecycle(6_000_000, Lifecycle::Resumed, 7);
        // A fault message longer than the schema allows is cut at a character boundary.
        b.set_error("\u{e9}".repeat(MAX_ERROR_CHARS + 500));
        let report = b.build(true);
        assert_eq!(
            report["error"].as_str().unwrap().chars().count(),
            MAX_ERROR_CHARS
        );
        assert_eq!(report["touch_to_tick_ms"]["count"], 1);
        assert_eq!(report["touch_to_tick_ms"]["p95"], 0.8);
        assert_eq!(
            report["overlay"],
            json!([{"show": 1, "t_ms": 3.0, "dismissed_t_ms": 3.2, "reward_callbacks": 1, "frames_after_dismiss": 1}])
        );
        let events: Vec<_> = report["lifecycle"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["event"].as_str().unwrap(), e["tick"].as_u64().unwrap()))
            .collect();
        assert_eq!(
            events,
            [
                ("first_frame", 0),
                ("interactive", 0),
                ("suspended", 7),
                ("resumed", 7)
            ]
        );
        assert_eq!(report["complete"], true);
    }

    #[test]
    fn report_stays_under_4_mib_with_every_series_full() {
        let mut b = builder();
        for i in 0..MAX_SERIES + 10 {
            b.add_sample(
                i as f64,
                Some(123.456 + i as f64 / 7.),
                Some("moderate"),
                Some(88.5),
            );
        }
        for i in 0..MAX_LIFECYCLE + 10 {
            b.add_lifecycle(i as u64 * 1_000_000, Lifecycle::Focused, i as u64);
        }
        for i in 0..MAX_SAVES + 10 {
            b.add_save(i as u64, "suspend", Some(1 << 20), 12.345, true);
        }
        for i in 0..MAX_CHECKPOINTS + 10 {
            b.add_checkpoint(i as u64 * 600, "f".repeat(64));
        }
        for i in 0..MAX_OVERLAYS + 10 {
            b.add_overlay(i as u64, OverlayEvent::Shown);
        }
        for i in 0..2 * MAX_TOUCH_SAMPLES as u64 {
            b.record_touch(1_000_000 + i * 977);
        }
        let report = b.build(true);
        let bytes = serde_json::to_vec(&report).unwrap();
        assert!(bytes.len() < MAX_REPORT_BYTES, "{} bytes", bytes.len());
        assert_eq!(
            report["series"]["t_s"].as_array().unwrap().len(),
            MAX_SERIES
        );
        assert_eq!(
            report["series"]["thermal"].as_array().unwrap().len(),
            MAX_SERIES
        );
        assert_eq!(
            report["lifecycle"].as_array().unwrap().len(),
            MAX_LIFECYCLE - 1,
            "one slot stays free"
        );
        assert_eq!(
            report["touch_to_tick_ms"]["samples"]
                .as_array()
                .unwrap()
                .len(),
            MAX_TOUCH_SAMPLES
        );
        assert_eq!(
            report["touch_to_tick_ms"]["count"],
            2 * MAX_TOUCH_SAMPLES as u64
        );
        b.add_lifecycle(1, Lifecycle::RunComplete, 0);
        assert_eq!(
            b.build(true)["lifecycle"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["event"],
            "run_complete"
        );
    }

    #[test]
    fn atomic_writer_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = builder();
        for round in 0..3 {
            b.add_sample(round as f64, Some(100.), Some("none"), None);
            write_atomic(dir.path(), &b.build(round == 2)).unwrap();
            let report: Value =
                serde_json::from_slice(&fs::read(dir.path().join("report.json")).unwrap()).unwrap();
            assert_eq!(report["series"]["t_s"].as_array().unwrap().len(), round + 1);
        }
        write_atomic_bytes(dir.path(), "frames.bin", &b.frames_bin()).unwrap();
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["frames.bin", "report.json"]);
        // A failed write cleans up after itself.
        assert!(write_atomic_bytes(&dir.path().join("missing"), "report.json", b"{}").is_err());
        // The 4 MiB bound is enforced before anything is written.
        assert!(write_atomic(dir.path(), &json!({"pad": "x".repeat(MAX_REPORT_BYTES)})).is_err());
    }

    #[test]
    fn a_completed_headless_run_leaves_the_files_the_checker_requires() {
        // check-lab-report.py wants frames.bin and full-report.json next to every complete report.
        let dir = tempfile::tempdir().unwrap();
        let mut b = builder();
        let headless = json!({"ticks": 600, "runs": 3, "passed": true});
        b.set_headless(headless.clone());
        write_headless_full_report(dir.path(), &headless).unwrap();
        write_atomic_bytes(dir.path(), "frames.bin", &b.frames_bin()).unwrap();
        write_atomic(dir.path(), &b.build(true)).unwrap();
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["frames.bin", "full-report.json", "report.json"]);
        let full: Value =
            serde_json::from_slice(&fs::read(dir.path().join("full-report.json")).unwrap())
                .unwrap();
        assert_eq!(full["headless"], headless);
        let report: Value =
            serde_json::from_slice(&fs::read(dir.path().join("report.json")).unwrap()).unwrap();
        assert_eq!(report["headless"], headless);
    }

    #[test]
    fn pushed_input_files_are_checked_before_use() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("tapes")).unwrap();
        fs::write(dir.path().join("tapes/a.json"), b"{}").unwrap();
        let good = crate::digest(b"{}");
        assert_eq!(
            verify_input_file(dir.path(), "tapes/a.json", &good, "tape").unwrap(),
            b"{}"
        );
        assert_eq!(
            verify_input_file(dir.path(), "tapes/a.json", &"0".repeat(64), "tape"),
            Err("tape_sha256_mismatch".into())
        );
        assert_eq!(
            verify_input_file(dir.path(), "tapes/b.json", &good, "tape"),
            Err("tape_missing".into())
        );
        // Streaming and whole-buffer hashes agree, across more than one chunk.
        let big = vec![7u8; 200_000];
        fs::write(dir.path().join("big.bin"), &big).unwrap();
        assert_eq!(
            sha256_file(&dir.path().join("big.bin")).unwrap(),
            crate::digest(&big)
        );
    }

    #[test]
    fn platform_parsers() {
        assert_eq!(
            parse_pss_kb("Rss:  100 kB\nPss:            2048 kB\nPss_Anon:       1 kB\n"),
            Some(2048)
        );
        assert_eq!(parse_pss_kb("Rss: 1 kB\n"), None);
        // Field 22 is the 20th after the command name, which may contain ") (".
        let stat = "123 (app (x) y) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 5000 0 0";
        assert_eq!(process_age_ms(stat, 100.5, 100), Some(50_500.));
        assert_eq!(
            process_age_ms(stat, 10.0, 100),
            None,
            "started after the boot clock's reading"
        );
        assert_eq!(android_thermal_name(3), Some("severe"));
        assert_eq!(android_thermal_name(-1), None);
        assert_eq!(ios_thermal_name(2), Some("serious"));
        assert_eq!(
            simulation_identity(
                &json!({"application_build": {"identities": {"simulation": "s"}}, "game_module_bindings": {"catalog_revision": "c"}})
            ),
            "s"
        );
        assert_eq!(
            simulation_identity(&json!({"game_module_bindings": {"catalog_revision": "c"}})),
            "c"
        );
        assert_eq!(simulation_identity(&json!({})), "unknown");
    }

    /// The sampler's schedule (the loop of `native/mobile/lab.rs`'s `Sampler`, with a simulated
    /// clock): 1 Hz while running; after an 8 s freeze (the app backgrounded and suspended) one
    /// sample on waking, then whole seconds again, and the report's `t_s` strictly increases.
    #[test]
    fn sampler_takes_one_sample_after_a_freeze() {
        let (mut slot, mut done, mut t) = (0u64, 0.0f64, Vec::new());
        while t.len() < 8 {
            // The thread wakes 0.4 ms after its slot, except that the process is frozen while it
            // waits for slot 3 and only runs again at 10.341 s.
            let wake = if slot == 3 {
                10.341
            } else {
                (slot as f64).max(done) + 0.0004
            };
            t.push(wake);
            done = wake + 0.0002; // the memory read
            slot = next_sample_slot(slot, done);
        }
        let t_ms: Vec<i64> = t.iter().map(|s| (s * 1000.).round() as i64).collect();
        assert_eq!(t_ms, [0, 1000, 2000, 10341, 11000, 12000, 13000, 14000]);
        // A wake-up just before a whole second does not sample twice in the same millisecond.
        assert_eq!(next_sample_slot(10, 10.9996), 12);
        assert_eq!(next_sample_slot(4, 4.0004), 5, "on time: the next second");

        let mut b = builder();
        for s in &t {
            b.add_sample(*s, Some(100.), Some("nominal"), None);
        }
        let series = b.build(true)["series"]["t_s"].clone();
        let series: Vec<f64> = series
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert!(series.windows(2).all(|w| w[0] < w[1]), "{series:?}");
    }

    /// The lab never changes simulation: stepping the Arena scene with `step_profiled` (what
    /// `lab.step` calls) and with `step` (what the host calls without a request) on the same
    /// seeded inputs gives equal checkpoint hashes at every checkpoint and at the end.
    #[test]
    fn checkpoint_hashes_are_identical_with_and_without_the_profiler() {
        let scene = include_str!("../../../examples/arena.scene.json");
        let mut plain = Simulation::from_json(scene, 1, false).unwrap();
        let mut profiled = Simulation::from_json(scene, 1, false).unwrap();
        let mut report = builder();
        let started = std::time::Instant::now();
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        let hash = |engine: &engine_core::Engine| {
            engine_core::canonical_hash(&engine.checkpoint().unwrap()).unwrap()
        };
        let mut moved = false;
        for tick in 1..=600u64 {
            let mut input = InputState::default();
            let axis = |n: u32| (n % 3) as f32 - 1.;
            input.actions.insert("move_x".into(), axis(next()));
            input.actions.insert("move_z".into(), axis(next()));
            if next() % 11 == 0 {
                input.actions.insert("dash".into(), 1.);
            }
            moved |= input.actions.values().any(|v| *v != 0.);
            plain.engine_mut().step(input.clone()).unwrap();
            let mut clock = || started.elapsed().as_secs_f64() * 1000.;
            let (result, tick_profile) = profiled.engine_mut().step_profiled(input, &mut clock);
            result.unwrap();
            report.add_profile(&tick_profile);
            report.tick_done(0, 1, false, true);
            if tick.is_multiple_of(CHECKPOINT_EVERY_TICKS) || tick == 100 {
                assert_eq!(
                    hash(plain.engine()),
                    hash(profiled.engine()),
                    "checkpoint at tick {tick}"
                );
            }
        }
        assert!(moved);
        assert_eq!(plain.engine().tick(), 600);
        assert_eq!(hash(plain.engine()), hash(profiled.engine()));
        assert_eq!(
            plain.engine().snapshot().unwrap(),
            profiled.engine().snapshot().unwrap()
        );
        let built = report.build(true);
        assert_eq!(built["ticks"]["completed"], 600);
        // The four phases every tick runs; the others only run when their feature is installed.
        for name in [
            "input_admission",
            "world_validation",
            "restore_validation",
            "presentation",
        ] {
            assert_eq!(
                built["phases_ms"][format!("phase.{name}")]["count"],
                600,
                "{name}"
            );
        }
    }

    /// The request scripts/device-lab/lab_request.py builds for `build --mode play --duration-s 45
    /// --run-id spk2-emu-play` is read by this parser (the transport string is shared by both).
    #[test]
    fn python_built_request_parses() {
        let request = LabRequest::from_base64url(
            "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6InNwazItZW11LXBsYXkiLCJtb2RlIjoicGxheSIsImR1cmF0aW9uX3MiOjQ1fQ",
        )
        .unwrap();
        assert_eq!(
            (request.run_id.as_str(), request.mode, request.duration_s),
            ("spk2-emu-play", LabMode::Play, 45)
        );
        let fault = LabRequest::from_base64url(
            "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6InNwazItZW11LWZhdWx0IiwibW9kZSI6ImZhdWx0IiwiZHVyYXRpb25fcyI6NjAsImZhdWx0Ijp7InBhbmljX2FmdGVyX3MiOjV9fQ",
        )
        .unwrap();
        assert_eq!(fault.fault_plan(), Some((FaultKind::Panic, 5)));
        // `lab_request.py build --mode headless_profile --scenario headless-60-1.json --validation periodic:300`.
        let periodic = LabRequest::from_base64url(
            "eyJmb3JtYXQiOiJlbmdpbmUubGFiLXJlcXVlc3RAMSIsInJ1bl9pZCI6InB4MThjLXBlcmlvZGljIiwibW9kZSI6ImhlYWRsZXNzX3Byb2ZpbGUiLCJkdXJhdGlvbl9zIjo2MCwic2NlbmFyaW8iOnsic2hhMjU2IjoiY2EzZDE2M2JhYjA1NTM4MTgyNzIyNjE0MDU2OGYzYmVmN2VhYWMxODdjZWJkNzY4NzhlMGI2M2U5ZTQ0MjM1NiIsInBhdGgiOiJzY2VuYXJpb3MvaGVhZGxlc3MtNjAtMS5qc29uIn0sInZhbGlkYXRpb24iOnsicGVyaW9kaWMiOjMwMH19",
        )
        .unwrap();
        assert_eq!(
            (periodic.mode, periodic.validation),
            (
                LabMode::HeadlessProfile,
                ValidationPolicy::Periodic { every: 300 }
            )
        );
    }

    /// A synthetic 12 s run with every section filled, fully deterministic. The report and
    /// `frames.bin` it produces are the fixtures the Python tests validate against
    /// schemas/lab-report-1.json and scripts/check-lab-report.py, so the writer and the checkers
    /// cannot drift apart. `LAB_UPDATE_FIXTURES=1 cargo test ... golden` rewrites them.
    #[test]
    fn golden_report_and_frames_match_the_fixtures() {
        let ms = |ms: f64| (ms * 1e6) as u64;
        let request = LabRequest::parse(&request(json!({"report_interval_ms": 1000}))).unwrap();
        let info = ReportInfo {
            app_id: "com.engine.mobilefixture".into(),
            version: "0.1.0".into(),
            build: None,
            simulation_identity: "ab".repeat(32),
            binary_sha256: Some("cd".repeat(32)),
            model: "Synthetic".into(),
            os: "Android 16 (API 36)".into(),
            gpu: Some("Synthetic GPU".into()),
            page_size: 4096,
            thermal_api: "athermal",
            memory_kind: "pss",
            render_scale_applied: true,
            process_age_ms: Some(412.3),
        };
        let refused = refusal_report(
            &LabRequest::refused(Some("r-1")),
            // A refusal comes before the renderer exists and before the binary hash is known.
            ReportInfo {
                gpu: None,
                binary_sha256: None,
                ..info.clone()
            },
            "tape_sha256_mismatch",
        );
        let mut b = ReportBuilder::new(&request, info);
        b.add_lifecycle(0, Lifecycle::Launched, 0);
        let mut start = 0u64;
        let mut tick = 0u64;
        for frame in 0..720u64 {
            // 16.7 ms frames; every 97th is 40 ms and frame 650 is a 120 ms stall.
            let interval = match frame {
                650 => 120.,
                f if f % 97 == 96 => 40.,
                _ => 16.7,
            };
            start += ms(interval);
            b.frame_begin(start, DT, 0.);
            if frame == 2 {
                b.add_lifecycle(start, Lifecycle::Focused, tick);
            }
            if frame == 640 {
                b.add_lifecycle(start, Lifecycle::Suspended, tick);
                b.add_save(start, "suspend", Some(48_211), 3.25, true);
                b.add_lifecycle(start + ms(500.), Lifecycle::Resumed, tick);
                b.frame_begin(start + ms(520.), DT, 0.);
                start += ms(520.);
            }
            if frame >= 3 {
                let step = start + ms(0.1);
                let work = 3.0 + (frame % 5) as f64 * 0.25;
                b.add_profile(&profile(work, work * 0.3));
                let touched = frame == 450;
                if touched {
                    b.add_touch(step - ms(0.05));
                }
                b.tick_done(step, step + ms(work), touched, true);
                tick += 1;
                b.set_tick(tick);
                if tick == 600 {
                    b.add_checkpoint(600, "ef".repeat(32));
                }
            }
            b.add_host_time(HostPhase::Ui, ms(0.4));
            b.add_host_time(HostPhase::Upload, ms(0.2));
            b.add_host_time(HostPhase::Render, ms(2.0 + (frame % 7) as f64 * 0.3));
            if frame == 600 {
                b.add_overlay(start, OverlayEvent::Shown);
            }
            if frame == 610 {
                b.add_overlay(start, OverlayEvent::Reward);
                b.add_overlay(start, OverlayEvent::Dismissed);
            }
            b.frame_end(start + ms(6.0), 0.);
        }
        for second in 0..=12 {
            b.add_sample(
                second as f64,
                Some(180. + second as f64 * 0.5),
                Some("none"),
                None,
            );
        }
        b.add_lifecycle(start + ms(7.), Lifecycle::RunComplete, tick);
        let report = b.build(true);
        let frames = b.frames_bin();
        assert_start_to_start(&frames);
        let directory =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/device-lab/tests/fixtures");
        if std::env::var_os("LAB_UPDATE_FIXTURES").is_some() {
            fs::create_dir_all(&directory).unwrap();
            fs::write(
                directory.join("report-sample.json"),
                serde_json::to_string_pretty(&report).unwrap() + "\n",
            )
            .unwrap();
            fs::write(directory.join("frames-sample.bin"), &frames).unwrap();
            fs::write(
                directory.join("report-refused.json"),
                serde_json::to_string_pretty(&refused).unwrap() + "\n",
            )
            .unwrap();
        }
        let stored: Value =
            serde_json::from_slice(&fs::read(directory.join("report-sample.json")).unwrap())
                .unwrap();
        assert_eq!(
            report, stored,
            "report-sample.json is stale: rerun with LAB_UPDATE_FIXTURES=1"
        );
        assert_eq!(
            frames,
            fs::read(directory.join("frames-sample.bin")).unwrap(),
            "frames-sample.bin is stale"
        );
        let stored: Value =
            serde_json::from_slice(&fs::read(directory.join("report-refused.json")).unwrap())
                .unwrap();
        assert_eq!(
            refused, stored,
            "report-refused.json is stale: rerun with LAB_UPDATE_FIXTURES=1"
        );
    }

    #[test]
    fn distribution_single_pass_quantiles_match_exact_order_statistics() {
        let cases: &[&[u32]] = &[
            &[],
            &[16_667],
            &[10_000, 20_000],
            &[45_000, 60_000, 120_000],
            &[0, 1, 16_666, 16_667, 39_999, 40_000, 75_000, 250_000],
            &[15_000, 16_000, 16_500, 16_667, 17_000, 18_000, 33_333],
        ];
        for &samples in cases {
            let mut dist = Distribution::default();
            for &value in samples {
                dist.record_us(value);
            }
            let mut sorted = samples.to_vec();
            sorted.sort_unstable();
            let stats = dist.stats_json();
            if sorted.is_empty() {
                assert_eq!(dist.nearest_ranks_us([50, 95, 99]), [0, 0, 0]);
                assert_eq!(stats["median_ms"], 0.);
                assert_eq!(stats["p95_ms"], 0.);
                continue;
            }
            let n = sorted.len();
            let expect_rank = |pct: usize| sorted[(n * pct).div_ceil(100).max(1) - 1];
            assert_eq!(
                dist.nearest_ranks_us([50, 95, 99]),
                [expect_rank(50), expect_rank(95), expect_rank(99)]
            );
            assert_eq!(dist.nearest_rank_us(50), expect_rank(50));
            assert_eq!(dist.nearest_rank_us(95), expect_rank(95));
            assert_eq!(dist.nearest_rank_us(99), expect_rank(99));
            let expect_median_ms = if n.is_multiple_of(2) {
                (sorted[n / 2 - 1] as f64 + sorted[n / 2] as f64) / 2000.
            } else {
                sorted[n / 2] as f64 / 1000.
            };
            assert_eq!(dist.median_ms(), expect_median_ms);
            assert_eq!(stats["median_ms"].as_f64().unwrap(), expect_median_ms);
            assert_eq!(
                stats["p95_ms"].as_f64().unwrap(),
                expect_rank(95) as f64 / 1000.
            );
        }
    }
}
