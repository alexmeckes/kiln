//! `engine.lab-report@1` assembly (`ReportBuilder`) and refusal report generation.
use super::{
    DT, Distribution, FrameRecord, FrameRing, HISTOGRAM_EDGES_US, LabRequest, MAX_CHECKPOINTS,
    MAX_ERROR_CHARS, MAX_LIFECYCLE, MAX_OVERLAYS, MAX_PENDING_TOUCHES, MAX_SAVES, MAX_SERIES,
    MAX_TOUCH_SAMPLES, OVER_2X_US, PHASE_PRESENTATION, PHASE_RESTORE_VALIDATION,
    PHASE_WORLD_VALIDATION, PHASES, REPORT_FORMAT, STALL_US, TARGET_MS, TOUCH_EXPIRY_NS, WARMUP_S,
    flag, slot,
};
use engine_core::TickProfile;
use serde_json::{Value, json};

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
/// Events from `lab.overlay_proxy`, one show at a time.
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
    pub(super) interactive_ns: Option<u64>,
    // frames (after warm-up)
    interval: Distribution,
    histogram: [u64; 12],
    pub(super) stalls: u64,
    pub(super) over_2x: u64,
    /// Callbacks the pacer skipped after the warm-up (`frames.skipped`).
    skipped: u64,
    /// `OVERLOAD_DISCARD` of a skipped callback, carried to the next record.
    carry_flags: u16,
    // ticks
    ticks_completed: u64,
    active_ns: u64,
    pub(super) overload_discards: u64,
    pub(super) discarded_ms: f64,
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
    /// End of a callback whose draw the pacer skipped. Its time, ticks and any discard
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
    pub(super) fn record_touch(&mut self, ns: u64) {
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
        // The app was suspended or resumed, the surface was lost, or focus changed (L3: INACTIVE
        // renders one frame, then stops): the next interval would span a frozen-time gap, and a
        // held touch never survives it. A focus change can arrive inside a frame (after
        // `frame_begin`); that frame keeps its record, so only the device events settle it.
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
pub(super) fn r3(value: f64) -> f64 {
    (value * 1000.).round() / 1000.
}
