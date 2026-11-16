//! Lab telemetry hooks for the winit mobile host (SPK-2; `docs/device-lab.md`, spikes.md §3).
//!
//! `Lab` is the one object `mobile.rs` calls. Without a request (`Lab::inactive()`) every hook is a
//! branch on one `Option` and the host behaves exactly as before. With an `engine.lab-request@1`
//! (Android intent extra `engine.lab`, iOS environment variable `ENGINE_LAB`) the hooks feed
//! `lab_core::ReportBuilder`, which writes `report.json` into the lab directory at most once per
//! `report_interval_ms`, then `frames.bin` and the last `report.json` when the run ends. The
//! full-state report (`full-report.json`) is the host's own `report()` output, written once at the
//! end of the run or on failure to the path `full_report_path` returns, so it does not distort
//! the measurement.
//!
//! The hooks never touch simulation state: ticks run through the same code as
//! `PlayerRuntime::step` (`step_profiled` reads a clock and nothing else), and the checkpoint hash
//! recorded every 600 ticks only reads. The API takes plain times, sizes and enums, no winit types,
//! so the raw-layer iOS host (`native/mobile_scene.rs`) calls the same hooks at the same events.
#[cfg(any(target_os = "android", target_os = "ios"))]
use super::Platform;
use super::lab_profile;
use crate::{
    Result, VerifiedPackage,
    lab_core::{
        self, CHECKPOINT_EVERY_TICKS, FaultKind, LabMode, LabPacing, LabRequest, Lifecycle,
        ReportBuilder, ReportInfo,
    },
    lab_tape::InputTape,
    native::PlayerRuntime,
    native_ui::TouchPhase,
};
use engine_core::InputState;
use serde_json::Value;
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

pub(crate) use crate::lab_core::HostPhase as Phase;
// Called by REL-1 / REL-2's `lab.overlay_proxy`.
#[allow(unused_imports)]
pub(crate) use crate::lab_core::OverlayEvent;

/// Lifecycle events `mobile.rs` reports; the lab adds `launched`, `first_frame`, `interactive`
/// and `run_complete` itself.
pub(crate) enum LabEvent<'a> {
    Focused(bool),
    Resumed,
    Suspended,
    SurfaceLost,
    SurfaceRestored,
    Fault(&'a str),
}

/// Overlay events posted from outside the winit handler, drained by `frame_begin`.
static OVERLAY_ACTIVE: AtomicBool = AtomicBool::new(false);
static OVERLAY_POSTED: Mutex<Vec<(Instant, OverlayEvent)>> = Mutex::new(Vec::new());
const MAX_POSTED: usize = 1_024;

/// Record an overlay event (shown, reward callback, dismissed) from any thread: REL-1's activity
/// through JNI and REL-2's view controller through `@_cdecl` call this with the time of the OS
/// callback. A no-op without a lab request (EI-032).
#[allow(dead_code)]
pub(crate) fn post_overlay(event: OverlayEvent) {
    if !OVERLAY_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(mut posted) = OVERLAY_POSTED.lock()
        && posted.len() < MAX_POSTED
    {
        posted.push((Instant::now(), event));
    }
}

/// The lab request and directory for the winit adapter: the Android intent extra `engine.lab` and
/// the app's external files directory, or the iOS `ENGINE_LAB` variable and `Documents/engine-lab`.
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(super) fn intake(platform: &Platform) -> (Option<String>, Option<PathBuf>) {
    (device::request(platform), device::lab_dir(platform))
}

/// `intake` for the scene-lifecycle iOS host (`native/mobile_scene.rs`), which has no winit
/// `Platform`. A scene that disconnects and reconnects starts a second host in the same process;
/// only the first opens the lab, so the second does not wipe the first run's outputs.
#[cfg(target_os = "ios")]
pub(crate) fn intake_scene() -> (Option<String>, Option<PathBuf>) {
    static OPENED: AtomicBool = AtomicBool::new(false);
    if OPENED.swap(true, Ordering::Relaxed) {
        return (None, None);
    }
    (device::request_env(), device::lab_dir_home())
}

/// The start of a timed host phase. Taking one reads no clock when the lab is off.
#[derive(Clone, Copy)]
pub(crate) struct Stamp(Option<Instant>);

pub(crate) struct Lab {
    state: Option<Box<State>>,
    refusal: Option<String>,
}

impl Lab {
    /// No request: nothing is opened, written or measured.
    pub fn inactive() -> Self {
        Self {
            state: None,
            refusal: None,
        }
    }

    /// Read the request, open the lab directory, check pushed files, start the 1 Hz sampler.
    /// `request` and `lab_dir` are `EhConfig.lab_request` and `lab_dir` (D5); the winit adapter
    /// reads them with `intake`. A request that cannot run is refused: it writes a complete report
    /// whose `error` names the cause, and `run_headless` then ends the launch.
    pub fn open(
        request: Option<String>,
        lab_dir: Option<PathBuf>,
        package: &VerifiedPackage,
    ) -> Self {
        // REL-5: store builds compile the lab out; no request is read and nothing is written.
        if !cfg!(feature = "lab") {
            return Self::inactive();
        }
        Self::open_with(request, || lab_dir, package)
    }

    fn open_with(
        text: Option<String>,
        lab_dir: impl FnOnce() -> Option<PathBuf>,
        package: &VerifiedPackage,
    ) -> Self {
        let Some(text) = text else {
            return Self::inactive();
        };
        let Some(dir) = lab_dir() else {
            eprintln!("engine-lab: lab_directory_unavailable");
            return Self {
                state: None,
                refusal: Some("lab_directory_unavailable".into()),
            };
        };
        // The previous run's outputs must not outlive it, whether this request runs or is refused;
        // pushed tapes and scenarios stay.
        for stale in [
            "report.json",
            "report.json.tmp",
            "frames.bin",
            "frames.bin.tmp",
            "full-report.json",
        ] {
            let _ = fs::remove_file(dir.join(stale));
        }
        let parsed = LabRequest::from_base64url(&text);
        let outcome = parsed.clone().and_then(|request| {
            fs::create_dir_all(&dir).map_err(|e| format!("lab_directory_unwritable: {e}"))?;
            State::start(dir.clone(), request, package)
        });
        match outcome {
            Ok(state) => Self {
                state: Some(Box::new(state)),
                refusal: None,
            },
            Err(code) => {
                let _ = fs::create_dir_all(&dir);
                refuse(&dir, &text, parsed.ok(), &code, package);
                Self {
                    state: None,
                    refusal: Some(code),
                }
            }
        }
    }

    /// BETA-E5: the kinds the request asks to fail on purpose (empty without one).
    pub fn presentation_fault_kinds(&self) -> Vec<String> {
        self.state
            .as_deref()
            .and_then(|state| state.core.request().presentation_faults.clone())
            .unwrap_or_default()
    }

    /// `Some` ends the launch before the event loop: a refused request, or `headless_profile`
    /// (`lab_profile.rs`), which opens no device. The report is complete when this returns.
    pub fn run_headless(&mut self, package: &VerifiedPackage) -> Option<Result<()>> {
        if let Some(code) = self.refusal.take() {
            return Some(Err(code));
        }
        let state = self.state.as_deref_mut()?;
        if state.mode != LabMode::HeadlessProfile {
            return None;
        }
        Some(state.run_headless_profile(package))
    }

    /// Start of `frame()`. `elapsed` and `accumulator` are what the loop adds to and reads from
    /// its tick accumulator. Injects the requested fault once its time has come.
    pub fn frame_begin(&mut self, now: Instant, elapsed: f64, accumulator: f64) {
        self.flush_final();
        let Some(state) = self.recording_mut() else {
            return;
        };
        let t = state.ns(now);
        state.drain_overlay();
        state.core.frame_begin(t, elapsed, accumulator);
        if let Some((kind, at)) = state.fault
            && t >= at
        {
            state.fault = None;
            let name = match kind {
                FaultKind::Panic => "panic",
                FaultKind::Abort => "abort",
            };
            let message = format!("fault_injected_{name}");
            state.core.set_error(message.clone());
            state.event(Lifecycle::Fault, state.tick);
            state.finish(false);
            match kind {
                FaultKind::Panic => panic!("engine-lab: {message}"),
                FaultKind::Abort => std::process::abort(),
            }
        }
    }

    /// Replaces `runtime.step(input)`: the same code with a clock when the lab is on.
    pub fn step(&mut self, runtime: &mut PlayerRuntime, input: InputState) -> Result<()> {
        match self.recording_mut() {
            Some(state) => state.step(runtime, input),
            None => runtime.step(input),
        }
    }

    /// Right after `devices.input.sample`. While the request names a tape, the input for run tick
    /// `n` (tick 0 is the first tick stepped after the lab run starts; `tick` is the simulation
    /// tick about to be stepped) is the tape's `input_at(n)` and the sampled touches are dropped;
    /// without one, `sampled` is returned unchanged. The trace records what is stepped.
    pub fn tape_input(&mut self, tick: u64, sampled: InputState) -> InputState {
        match self.recording_mut() {
            Some(State {
                tape: Some(tape),
                tape_origin,
                ..
            }) => tape.input_at(tick.saturating_sub(*tape_origin.get_or_insert(tick))),
            _ => sampled,
        }
    }

    /// The existing per-tick trace condition: soaks skip the trace unless a tape is requested.
    pub fn trace_inputs(&self) -> bool {
        self.recording()
            .is_none_or(|state| state.mode != LabMode::Soak)
    }

    /// A lab run is recording (`EH_STATE_KEEP_SCREEN_ON`, D3).
    pub fn active(&self) -> bool {
        self.recording().is_some()
    }

    pub fn stamp(&self) -> Stamp {
        Stamp(self.recording().map(|_| Instant::now()))
    }
    /// End of a host phase (`host.ui`, `host.upload`, `host.render`).
    pub fn time(&mut self, phase: Phase, since: Stamp) {
        if let (Some(state), Some(at)) = (self.recording_mut(), since.0) {
            let ns = at.elapsed().as_nanos() as u64;
            state.core.add_host_time(phase, ns);
        }
    }

    /// H15: end of a callback. `accumulator` is the loop's accumulator after its ticks. A
    /// `presented` frame writes a record; a callback the pacer skipped writes none and is no
    /// interval, but its time and ticks count (EN-34). `gpu` returns the renderer's capabilities
    /// JSON; it is called once, on a presented frame, for the adapter name. A run can end on
    /// either kind.
    pub fn frame_end(&mut self, accumulator: f64, presented: bool, gpu: impl FnOnce() -> String) {
        let Some(state) = self.recording_mut() else {
            return;
        };
        let t = state.now_ns();
        if !presented {
            state.core.frame_skipped(t, accumulator);
        } else {
            state.core.frame_end(t, accumulator);
        }
        if presented && !state.core.has_gpu() {
            let capabilities: Value = serde_json::from_str(&gpu()).unwrap_or(Value::Null);
            let adapter = capabilities["adapter"].as_str().unwrap_or("unknown");
            state.core.set_gpu(adapter.to_owned());
        }
        if t >= state.duration_ns {
            state.event(Lifecycle::RunComplete, state.tick);
            state.finish(true);
        } else if t >= state.next_report_ns {
            state.next_report_ns = t + state.interval_ns;
            state.write_report();
        }
    }

    /// H7: the loop's tick accumulator cap for this callback, in seconds.
    pub fn tick_cap(&mut self, cap_s: f64) {
        if let Some(state) = self.recording_mut() {
            state.core.set_tick_cap(cap_s);
        }
    }

    /// H17: the run requested `pacing: active`, so the host hints `ActivityMode::Active` while it
    /// records. Tape input never counts as a touch.
    pub fn pins_active(&self) -> bool {
        self.recording()
            .is_some_and(|state| state.core.request().pacing() == LabPacing::Active)
    }

    /// A touch reached the host (arrival time is now).
    pub fn touch(&mut self, phase: TouchPhase) {
        // While a tape plays, live touches reach no simulation input, so they have no latency.
        if let Some(state) = self.recording_mut()
            && state.tape.is_none()
            && matches!(phase, TouchPhase::Started)
        {
            let t = state.now_ns();
            state.core.add_touch(t);
        }
    }

    /// Events are stamped with the tick of the last step, so a suspend/resume pair shows how many
    /// ticks ran in between (`background_ticks` must be 0).
    pub fn lifecycle(&mut self, event: LabEvent<'_>) {
        self.flush_final();
        let Some(state) = self.recording_mut() else {
            return;
        };
        let tick = state.tick;
        match event {
            LabEvent::Focused(true) => state.event(Lifecycle::Focused, tick),
            LabEvent::Focused(false) => state.event(Lifecycle::Unfocused, tick),
            LabEvent::Resumed => state.event(Lifecycle::Resumed, tick),
            LabEvent::SurfaceLost => {
                state.surface_lost = true;
                state.event(Lifecycle::SurfaceLost, tick);
            }
            // Reported on every resize that has pixels: only the first after a loss is an event.
            LabEvent::SurfaceRestored => {
                if std::mem::take(&mut state.surface_lost) {
                    state.event(Lifecycle::SurfaceRestored, tick);
                }
            }
            LabEvent::Suspended => {
                state.event(Lifecycle::Suspended, tick);
                // A backgrounded app may be killed: persist what the run has now.
                state.write_report_now();
            }
            LabEvent::Fault(message) => {
                state.core.set_error(format!("fault: {message}"));
                state.event(Lifecycle::Fault, tick);
                state.finish(false);
            }
        }
    }

    /// Replaces `frames == 1 || frames % 30 == 0`. During a lab run the full-state report is
    /// written once, at the end of the run or on failure.
    pub fn full_report_due(&self, frames: u64) -> bool {
        match &self.state {
            None => frames == 1 || frames.is_multiple_of(30),
            Some(state) => state.full_report_armed.get(),
        }
    }
    /// Where `report()` writes: the lab directory's `full-report.json` once for the report the lab
    /// armed, else the usual `mobile-report.json` in the private root.
    pub fn full_report_path(&self, root: &Path) -> PathBuf {
        match self.state.as_deref() {
            Some(state) if state.full_report_armed.take() => state.dir.join("full-report.json"),
            _ => root.join("mobile-report.json"),
        }
    }

    /// The pixel size the renderer should use for a window of `pixels`: `host.render_scale` is a
    /// presentation setting, applied through the swapchain/drawable extent so the window's own
    /// size, the UI layout and touch coordinates stay at 1.0.
    pub fn surface_size(&mut self, pixels: [u32; 2]) -> [u32; 2] {
        let Some(state) = self.recording_mut() else {
            return pixels;
        };
        let scale = state.core.request().render_scale();
        if scale == 1.0 {
            return pixels;
        }
        state.core.set_render_scale_applied(true);
        pixels.map(|side| ((side as f64 * scale).round() as u32).max(1))
    }

    /// From REL-1 / REL-2's overlay proxy; a no-op without a request.
    #[allow(dead_code)]
    pub fn overlay(&mut self, event: OverlayEvent) {
        if let Some(state) = self.recording_mut() {
            let t = state.now_ns();
            state.core.add_overlay(t, event);
        }
    }

    /// The completed run's last report waits for the full-state report: a puller that sees
    /// `complete: true` finds `full-report.json` already written.
    fn flush_final(&mut self) {
        if let Some(state) = self.state.as_deref_mut()
            && let Some(report) = state.pending_final.take()
            && let Err(error) = lab_core::write_atomic(&state.dir, &report)
        {
            eprintln!("engine-lab: {error}");
        }
    }
    fn recording(&self) -> Option<&State> {
        self.state.as_deref().filter(|state| !state.done)
    }
    fn recording_mut(&mut self) -> Option<&mut State> {
        self.state.as_deref_mut().filter(|state| !state.done)
    }
}

struct State {
    t0: Instant,
    dir: PathBuf,
    core: ReportBuilder,
    mode: LabMode,
    duration_ns: u64,
    interval_ns: u64,
    next_report_ns: u64,
    fault: Option<(FaultKind, u64)>,
    tick: u64,
    checkpoint_tick: u64,
    surface_lost: bool,
    writer: Writer,
    sampler: Sampler,
    binary_sha256: Arc<Mutex<Option<String>>>,
    done: bool,
    /// The final report of a run that ended normally, written by the next hook call.
    pending_final: Option<Value>,
    /// The request's tape and the simulation tick it started at (`tape_input`).
    tape: Option<InputTape>,
    tape_origin: Option<u64>,
    /// Set when the run ends; `report()` consumes it to write `full-report.json` once.
    full_report_armed: Cell<bool>,
}

impl State {
    fn start(dir: PathBuf, request: LabRequest, package: &VerifiedPackage) -> Result<Self> {
        let tape = request
            .trace
            .as_ref()
            .map(|trace| {
                let bytes = lab_core::verify_input_file(&dir, &trace.path, &trace.tape, "tape")?;
                InputTape::parse(&bytes).map_err(|error| format!("tape_invalid: {error}"))
            })
            .transpose()?;
        if let Some(scenario) = &request.scenario {
            lab_core::verify_input_file(&dir, &scenario.path, &scenario.sha256, "scenario")?;
        }
        let t0 = Instant::now();
        let mut info = report_info(package);
        info.render_scale_applied = request.render_scale() == 1.0;
        let binary_sha256 = Arc::new(Mutex::new(None));
        if let Some(binary) = device::binary_path() {
            let slot = binary_sha256.clone();
            // Off the render thread: the binary is tens of MB.
            std::thread::spawn(move || {
                if let Ok(sha256) = lab_core::sha256_file(&binary)
                    && let Ok(mut slot) = slot.lock()
                {
                    *slot = Some(sha256);
                }
            });
        }
        let mut core = ReportBuilder::new(&request, info);
        core.add_lifecycle(0, Lifecycle::Launched, 0);
        OVERLAY_ACTIVE.store(true, Ordering::Relaxed);
        let mut state = Self {
            t0,
            writer: Writer::spawn(dir.clone()),
            sampler: Sampler::spawn(t0, device::thermal_available()),
            dir,
            core,
            mode: request.mode,
            duration_ns: request.duration_s as u64 * 1_000_000_000,
            interval_ns: request.report_interval_ms as u64 * 1_000_000,
            next_report_ns: 0,
            fault: request
                .fault_plan()
                .map(|(kind, seconds)| (kind, seconds as u64 * 1_000_000_000)),
            tick: 0,
            checkpoint_tick: 0,
            surface_lost: false,
            binary_sha256,
            done: false,
            pending_final: None,
            tape,
            tape_origin: None,
            full_report_armed: Cell::new(false),
        };
        state.next_report_ns = state.interval_ns;
        state.write_report_now();
        Ok(state)
    }

    /// The phone-side `engine profile`: every measured tick feeds `phases_ms` and the tick count,
    /// the outcome becomes the report's `headless` object, and the complete report ends the run.
    fn run_headless_profile(&mut self, package: &VerifiedPackage) -> Result<()> {
        let scenario = self
            .core
            .request()
            .scenario
            .clone()
            .ok_or("scenario_missing")?;
        let validation = self.core.request().validation;
        let core = &mut self.core;
        let outcome = lab_profile::run(&self.dir, &scenario, package, validation, |profile| {
            core.add_profile(profile);
            core.tick_done(0, 0, false, true);
        });
        match outcome {
            Ok(outcome) => {
                let headless = outcome.to_json();
                if let Err(error) = lab_core::write_headless_full_report(&self.dir, &headless) {
                    eprintln!("engine-lab: {error}");
                }
                self.core.set_headless(headless);
                self.event(Lifecycle::RunComplete, 0);
                self.finish(false);
                Ok(())
            }
            Err(error) => {
                self.core.set_error(error.clone());
                self.event(Lifecycle::Fault, 0);
                self.finish(false);
                Err(error)
            }
        }
    }

    fn drain_overlay(&mut self) {
        let posted = OVERLAY_POSTED
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        for (at, event) in posted {
            let t = self.ns(at);
            self.core.add_overlay(t, event);
        }
    }
    fn ns(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.t0).as_nanos() as u64
    }
    fn now_ns(&self) -> u64 {
        self.ns(Instant::now())
    }
    fn event(&mut self, event: Lifecycle, tick: u64) {
        let t = self.now_ns();
        self.tick = tick;
        self.core.add_lifecycle(t, event, tick);
    }

    /// `PlayerRuntime::step` with a clock: `step_profiled` runs the same body (EI-058).
    fn step(&mut self, runtime: &mut PlayerRuntime, input: InputState) -> Result<()> {
        let reflects_input = input.actions.values().any(|value| *value != 0.);
        let start = self.now_ns();
        let t0 = self.t0;
        let mut clock = move || t0.elapsed().as_secs_f64() * 1000.;
        let (result, profile) = runtime.step_profiled(input, &mut clock);
        let end = self.now_ns();
        self.core.add_profile(&profile);
        self.core
            .tick_done(start, end, reflects_input, result.is_ok());
        if result.is_ok() {
            self.after_tick(runtime);
        }
        result
    }
    /// Every 600 ticks, record the canonical checkpoint hash for diagnosis. Reading only. Its
    /// cost stays in the frame interval: intervals are start-to-start times of frame callbacks.
    fn after_tick(&mut self, runtime: &PlayerRuntime) {
        let tick = runtime.engine().tick();
        self.tick = tick;
        self.core.set_tick(tick);
        if tick == 0 || !tick.is_multiple_of(CHECKPOINT_EVERY_TICKS) || tick == self.checkpoint_tick
        {
            return;
        }
        self.checkpoint_tick = tick;
        if let Ok(hash) = runtime
            .engine()
            .checkpoint()
            .and_then(|checkpoint| engine_core::canonical_hash(&checkpoint))
        {
            self.core.add_checkpoint(tick, hash);
        }
    }

    /// Fold what the sampler thread and the hashing thread produced into the builder.
    fn collect(&mut self, wait: bool) {
        let drained = if wait {
            self.sampler
                .samples
                .lock()
                .ok()
                .map(|mut s| std::mem::take(&mut *s))
        } else {
            self.sampler
                .samples
                .try_lock()
                .ok()
                .map(|mut s| std::mem::take(&mut *s))
        };
        for sample in drained.unwrap_or_default() {
            self.core
                .add_sample(sample.t_s, sample.memory_mb, sample.thermal, None);
        }
        if let Ok(mut slot) = self.binary_sha256.try_lock()
            && let Some(sha256) = slot.take()
        {
            self.core.set_binary_sha256(sha256);
        }
    }
    /// The periodic report: built here, written by the writer thread (dropped if it is busy).
    fn write_report(&mut self) {
        self.collect(false);
        let report = self.core.build(false);
        self.writer.send(report);
    }
    fn write_report_now(&mut self) {
        self.collect(false);
        if let Err(error) = lab_core::write_atomic(&self.dir, &self.core.build(false)) {
            eprintln!("engine-lab: {error}");
        }
    }
    /// The last report (`complete: true`), `frames.bin`, and the arming of `full-report.json`.
    /// `deferred` holds the report back until the full-state report is on disk (a run that
    /// ended normally); a failing run writes it now, because the process is about to end.
    fn finish(&mut self, deferred: bool) {
        OVERLAY_ACTIVE.store(false, Ordering::Relaxed);
        self.drain_overlay();
        self.sampler.stop();
        self.writer.close();
        self.collect(true);
        let report = self.core.build(true);
        if let Err(error) =
            lab_core::write_atomic_bytes(&self.dir, "frames.bin", &self.core.frames_bin())
        {
            eprintln!("engine-lab: {error}");
        }
        if deferred {
            self.pending_final = Some(report);
        } else if let Err(error) = lab_core::write_atomic(&self.dir, &report) {
            eprintln!("engine-lab: {error}");
        }
        self.done = true;
        self.full_report_armed.set(true);
    }
}

/// A refused request: a complete report whose `error` is the cause.
fn refuse(
    dir: &Path,
    text: &str,
    request: Option<LabRequest>,
    code: &str,
    package: &VerifiedPackage,
) {
    let run_id = lab_core::decode_base64url(text)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| value["run_id"].as_str().map(str::to_owned));
    let request = request.unwrap_or_else(|| LabRequest::refused(run_id.as_deref()));
    let report = lab_core::refusal_report(&request, report_info(package), code);
    if let Err(error) = lab_core::write_atomic(dir, &report) {
        eprintln!("engine-lab: {error}");
    }
    eprintln!("engine-lab: request refused: {code}");
}

fn report_info(package: &VerifiedPackage) -> ReportInfo {
    let manifest = package
        .file("export-manifest.json")
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .unwrap_or(Value::Null);
    let (model, os, page_size) = device::describe();
    ReportInfo {
        app_id: package.config.app_id.clone(),
        version: package.config.app_version.clone(),
        build: None,
        simulation_identity: lab_core::simulation_identity(&manifest),
        model,
        os,
        page_size,
        thermal_api: if device::thermal_available() {
            device::THERMAL_API
        } else {
            "none"
        },
        memory_kind: device::MEMORY_KIND,
        process_age_ms: device::process_age_ms(),
        ..ReportInfo::default()
    }
}

/// Reports go to disk off the render thread. `send` drops a report when the writer is busy; the
/// next one supersedes it.
struct Writer {
    tx: Option<SyncSender<Value>>,
    handle: Option<JoinHandle<()>>,
}
impl Writer {
    fn spawn(dir: PathBuf) -> Self {
        let (tx, rx) = sync_channel::<Value>(1);
        let handle = std::thread::spawn(move || {
            while let Ok(report) = rx.recv() {
                if let Err(error) = lab_core::write_atomic(&dir, &report) {
                    eprintln!("engine-lab: {error}");
                }
            }
        });
        Self {
            tx: Some(tx),
            handle: Some(handle),
        }
    }
    fn send(&self, report: Value) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(report);
        }
    }
    fn close(&mut self) {
        self.tx = None;
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct Sample {
    t_s: f64,
    memory_mb: Option<f64>,
    thermal: Option<&'static str>,
}
/// Memory and thermal at 1 Hz on their own thread: reading `smaps_rollup` takes milliseconds.
/// After the process was frozen in the background it samples once and skips the slots it missed
/// (`lab_core::next_sample_slot`).
struct Sampler {
    stop: Arc<AtomicBool>,
    samples: Arc<Mutex<Vec<Sample>>>,
    handle: Option<JoinHandle<()>>,
}
impl Sampler {
    fn spawn(t0: Instant, thermal_available: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(Mutex::new(Vec::new()));
        let (flag, out) = (stop.clone(), samples.clone());
        let handle = std::thread::spawn(move || {
            let thermal = thermal_available.then(device::Thermal::open).flatten();
            let mut slot = 0u64;
            for _ in 0..7_200 {
                let due = t0 + Duration::from_secs(slot);
                while !flag.load(Ordering::Relaxed) {
                    let now = Instant::now();
                    if now >= due {
                        break;
                    }
                    std::thread::sleep((due - now).min(Duration::from_millis(100)));
                }
                if flag.load(Ordering::Relaxed) {
                    return;
                }
                let sample = Sample {
                    t_s: t0.elapsed().as_secs_f64(),
                    memory_mb: device::memory_mb(),
                    thermal: thermal.as_ref().and_then(device::Thermal::read),
                };
                if let Ok(mut out) = out.lock() {
                    out.push(sample);
                }
                slot = lab_core::next_sample_slot(slot, t0.elapsed().as_secs_f64());
            }
        });
        Self {
            stop,
            samples,
            handle: Some(handle),
        }
    }
    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// ---- device glue: begin ----

/// Android: the request is the launch intent's `engine.lab` string extra, read through JNI from
/// the activity `android-activity` hands us; the lab directory is the app's external files
/// directory (`adb pull` works without `run-as`); memory is PSS from `smaps_rollup`; thermal is
/// `AThermal_*`, looked up with `dlsym` because the APK's `minSdkVersion` (26) is below the API
/// (30) that introduced it.
#[cfg(target_os = "android")]
mod device {
    use super::Platform;
    use crate::lab_core;
    use std::{
        ffi::{CStr, c_char, c_int, c_void},
        fs,
        path::PathBuf,
    };

    pub const MEMORY_KIND: &str = "pss";
    pub const THERMAL_API: &str = "athermal";

    pub fn request(platform: &Platform) -> Option<String> {
        use jni::{
            jni_sig, jni_str,
            objects::{JObject, JString, JValue},
        };
        let app = &platform.app;
        // SAFETY: android-activity keeps the JavaVM and a global reference to the activity valid
        // for as long as `app` lives.
        let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) };
        vm.attach_current_thread(|env| -> jni::errors::Result<Option<String>> {
            // The activity reference belongs to android-activity: never delete it.
            let activity = std::mem::ManuallyDrop::new(unsafe {
                JObject::from_raw(env, app.activity_as_ptr().cast())
            });
            let intent = env
                .call_method(
                    &*activity,
                    jni_str!("getIntent"),
                    jni_sig!("()Landroid/content/Intent;"),
                    &[],
                )?
                .l()?;
            if intent.as_raw().is_null() {
                return Ok(None);
            }
            let key = env.new_string("engine.lab")?;
            let value = env
                .call_method(
                    &intent,
                    jni_str!("getStringExtra"),
                    jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"),
                    &[JValue::Object(&key)],
                )?
                .l()?;
            if value.as_raw().is_null() {
                return Ok(None);
            }
            let text = env.cast_local::<JString>(value)?;
            Ok(Some(text.try_to_string(env)?))
        })
        .ok()
        .flatten()
    }

    pub fn lab_dir(platform: &Platform) -> Option<PathBuf> {
        Some(platform.app.external_data_path()?.join("engine-lab"))
    }

    fn property(name: &CStr) -> Option<String> {
        let mut value = [0 as c_char; 92];
        // SAFETY: bionic writes at most PROP_VALUE_MAX (92) bytes and a terminator.
        let length = unsafe { libc::__system_property_get(name.as_ptr(), value.as_mut_ptr()) };
        (length > 0).then(|| {
            unsafe { CStr::from_ptr(value.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        })
    }
    /// Model, OS and page size.
    pub fn describe() -> (String, String, u32) {
        let model = property(c"ro.product.model").unwrap_or_else(|| "unknown".into());
        let release = property(c"ro.build.version.release").unwrap_or_else(|| "?".into());
        let api = property(c"ro.build.version.sdk").unwrap_or_else(|| "?".into());
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        (
            model,
            format!("Android {release} (API {api})"),
            page.max(0) as u32,
        )
    }

    /// Process start (`/proc/self/stat` field 22) against `CLOCK_BOOTTIME`. SELinux denies app
    /// processes `/proc/uptime` (`proc_uptime`), which reads the same clock (EI-141).
    pub fn process_age_ms() -> Option<f64> {
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `now` is a writable `timespec`.
        if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) } != 0 {
            return None;
        }
        lab_core::process_age_ms(
            &fs::read_to_string("/proc/self/stat").ok()?,
            now.tv_sec as f64 + now.tv_nsec as f64 / 1e9,
            ticks.max(1) as u64,
        )
    }
    pub fn memory_mb() -> Option<f64> {
        let kb = lab_core::parse_pss_kb(&fs::read_to_string("/proc/self/smaps_rollup").ok()?)?;
        Some(kb as f64 / 1024.)
    }

    type Acquire = unsafe extern "C" fn() -> *mut c_void;
    type Status = unsafe extern "C" fn(*mut c_void) -> c_int;
    type Release = unsafe extern "C" fn(*mut c_void);
    fn symbol(library: *mut c_void, name: &CStr) -> *mut c_void {
        unsafe { libc::dlsym(library, name.as_ptr()) }
    }
    fn libandroid() -> *mut c_void {
        unsafe { libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW) }
    }
    /// `AThermal_acquireManager` exists (API 30+).
    pub fn thermal_available() -> bool {
        let library = libandroid();
        !library.is_null()
            && !symbol(library, c"AThermal_acquireManager").is_null()
            && !symbol(library, c"AThermal_getCurrentThermalStatus").is_null()
    }
    pub struct Thermal {
        manager: *mut c_void,
        status: Status,
        release: Option<Release>,
    }
    impl Thermal {
        pub fn open() -> Option<Self> {
            let library = libandroid();
            if library.is_null() {
                return None;
            }
            let acquire = symbol(library, c"AThermal_acquireManager");
            let status = symbol(library, c"AThermal_getCurrentThermalStatus");
            let release = symbol(library, c"AThermal_releaseManager");
            if acquire.is_null() || status.is_null() {
                return None;
            }
            // SAFETY: these are the NDK's documented signatures (android/thermal.h).
            let manager = unsafe { std::mem::transmute::<*mut c_void, Acquire>(acquire)() };
            (!manager.is_null()).then(|| Self {
                manager,
                status: unsafe { std::mem::transmute::<*mut c_void, Status>(status) },
                release: (!release.is_null())
                    .then(|| unsafe { std::mem::transmute::<*mut c_void, Release>(release) }),
            })
        }
        pub fn read(&self) -> Option<&'static str> {
            lab_core::android_thermal_name(unsafe { (self.status)(self.manager) })
        }
    }
    impl Drop for Thermal {
        fn drop(&mut self) {
            if let Some(release) = self.release {
                unsafe { release(self.manager) };
            }
        }
    }

    /// The shared library this code is in, for `build.binary_sha256`. Inside an uncompressed APK
    /// mapping there is no file to hash and the report says `null`.
    pub fn binary_path() -> Option<PathBuf> {
        let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
        let probe = binary_path as fn() -> Option<PathBuf> as *const c_void;
        let found = unsafe { libc::dladdr(probe, &mut info) };
        if found == 0 || info.dli_fname.is_null() {
            return None;
        }
        let path = PathBuf::from(
            unsafe { CStr::from_ptr(info.dli_fname) }
                .to_string_lossy()
                .into_owned(),
        );
        path.is_file().then_some(path)
    }
}

/// iOS (device and Simulator): the request is the `ENGINE_LAB` environment variable (devicectl
/// `--environment-variables`, `SIMCTL_CHILD_ENGINE_LAB`); the lab directory is
/// `$HOME/Documents/engine-lab`; memory is `phys_footprint` from `task_info(TASK_VM_INFO)`;
/// thermal is `NSProcessInfo.thermalState`.
#[cfg(target_os = "ios")]
mod device {
    use super::Platform;
    use crate::lab_core;
    use std::{
        ffi::{CString, c_int, c_void},
        path::PathBuf,
    };

    pub const MEMORY_KIND: &str = "phys_footprint";
    pub const THERMAL_API: &str = "nsprocessinfo";

    pub fn request(_: &Platform) -> Option<String> {
        request_env()
    }
    pub fn lab_dir(_: &Platform) -> Option<PathBuf> {
        lab_dir_home()
    }
    pub fn request_env() -> Option<String> {
        std::env::var("ENGINE_LAB").ok().filter(|v| !v.is_empty())
    }
    pub fn lab_dir_home() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("HOME")?).join("Documents/engine-lab"))
    }

    fn sysctl_string(name: &str) -> Option<String> {
        let name = CString::new(name).ok()?;
        let mut size = 0usize;
        // SAFETY: the first call only asks for the size; the second fills a buffer of that size.
        unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if size == 0 {
            return None;
        }
        let mut bytes = vec![0u8; size];
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                bytes.as_mut_ptr().cast::<c_void>(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if status != 0 {
            return None;
        }
        bytes.truncate(size);
        while bytes.last() == Some(&0) {
            bytes.pop();
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
    /// Model, OS and page size. The Simulator reports the host's `hw.machine` and macOS version,
    /// so its own model identifier and runtime version (set in the app's environment) win.
    pub fn describe() -> (String, String, u32) {
        let simulator = std::env::var("SIMULATOR_MODEL_IDENTIFIER").ok();
        let model = simulator
            .clone()
            .or_else(|| sysctl_string("hw.machine"))
            .unwrap_or_else(|| "unknown".into());
        let version = std::env::var("SIMULATOR_RUNTIME_VERSION")
            .ok()
            .or_else(|| sysctl_string("kern.osproductversion"))
            .unwrap_or_else(|| "?".into());
        let os = format!(
            "iOS {version}{}",
            if simulator.is_some() {
                " (Simulator)"
            } else {
                ""
            }
        );
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        (model, os, page.max(0) as u32)
    }

    /// `struct proc_bsdinfo` of <sys/proc_info.h> (136 bytes). libc declares it, `proc_pidinfo` and
    /// `PROC_PIDTBSDINFO` for macOS only, so iOS declares what it calls.
    #[repr(C)]
    #[allow(dead_code)]
    struct ProcBsdInfo {
        flags: u32,
        status: u32,
        xstatus: u32,
        pid: u32,
        ppid: u32,
        uid: u32,
        gid: u32,
        ruid: u32,
        rgid: u32,
        svuid: u32,
        svgid: u32,
        rfu_1: u32,
        comm: [u8; 16],
        name: [u8; 32],
        nfiles: u32,
        pgid: u32,
        pjobc: u32,
        tdev: u32,
        tpgid: u32,
        nice: i32,
        start_tvsec: u64,
        start_tvusec: u64,
    }
    const PROC_PIDTBSDINFO: c_int = 3;
    unsafe extern "C" {
        fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            buffersize: c_int,
        ) -> c_int;
    }

    /// Process start from `proc_pidinfo(PROC_PIDTBSDINFO)` against the wall clock.
    pub fn process_age_ms() -> Option<f64> {
        let mut info: ProcBsdInfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<ProcBsdInfo>() as c_int;
        // SAFETY: `info` is a writable `proc_bsdinfo` of `size` bytes.
        let got = unsafe {
            proc_pidinfo(
                libc::getpid(),
                PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut ProcBsdInfo).cast::<c_void>(),
                size,
            )
        };
        if got != size {
            return None;
        }
        let started = info.start_tvsec as f64 + info.start_tvusec as f64 / 1e6;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs_f64();
        (now >= started).then_some((now - started) * 1000.)
    }

    /// `phys_footprint`, the number jetsam judges.
    pub fn memory_mb() -> Option<f64> {
        use mach2::{
            kern_return::KERN_SUCCESS, message::mach_msg_type_number_t, task::task_info,
            task_info::task_vm_info, traps::mach_task_self,
        };
        const TASK_VM_INFO: u32 = 22;
        let mut info: task_vm_info = unsafe { std::mem::zeroed() };
        let mut count = (std::mem::size_of::<task_vm_info>() / std::mem::size_of::<c_int>())
            as mach_msg_type_number_t;
        // SAFETY: `info` is a zeroed `task_vm_info` and `count` its size in 32-bit words; the
        // kernel fills the prefix it knows and lowers `count`.
        let status = unsafe {
            task_info(
                mach_task_self(),
                TASK_VM_INFO,
                (&mut info as *mut task_vm_info).cast(),
                &mut count,
            )
        };
        // The struct is `packed(4)`: copy the field out, never reference it.
        let footprint = { info.phys_footprint };
        (status == KERN_SUCCESS).then(|| footprint as f64 / (1024. * 1024.))
    }

    pub fn thermal_available() -> bool {
        true
    }
    pub struct Thermal;
    impl Thermal {
        pub fn open() -> Option<Self> {
            Some(Self)
        }
        #[allow(unused_unsafe)]
        pub fn read(&self) -> Option<&'static str> {
            use objc2_foundation::NSProcessInfo;
            // SAFETY: plain property reads on the shared `NSProcessInfo`.
            let state = unsafe { NSProcessInfo::processInfo().thermalState() };
            lab_core::ios_thermal_name(state.0 as i64)
        }
    }

    pub fn binary_path() -> Option<PathBuf> {
        std::env::current_exe().ok()
    }
}

/// Any other host (the macOS embed driver): no request source, no phone sensors.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod device {
    use std::path::PathBuf;

    pub const MEMORY_KIND: &str = "none";
    pub const THERMAL_API: &str = "none";

    pub fn describe() -> (String, String, u32) {
        ("desktop".into(), std::env::consts::OS.into(), 4096)
    }
    pub fn process_age_ms() -> Option<f64> {
        None
    }
    pub fn memory_mb() -> Option<f64> {
        None
    }
    pub fn thermal_available() -> bool {
        false
    }
    pub struct Thermal;
    impl Thermal {
        pub fn open() -> Option<Self> {
            None
        }
        pub fn read(&self) -> Option<&'static str> {
            None
        }
    }
    pub fn binary_path() -> Option<PathBuf> {
        None
    }
}

// ---- device glue: end ----
