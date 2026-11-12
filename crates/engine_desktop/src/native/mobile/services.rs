//! Platform services (H3, H7.3, H7.6; MH-09a). One `PlatformHost` with no modules: it delivers
//! the session, the clock samples and the lifecycle and resumed facts to the world and keeps the
//! journal at `saves/platform.journal`. Inbound port events are validated, counted and dropped
//! with one log line, and every request is answered `unsupported(platform)`.
use super::{
    ffi::{
        Callbacks, EH_BUSY, EH_LOG_INFO, EH_LOG_WARN, EH_OK, EH_PLATFORM_ANDROID, EH_PLATFORM_IOS,
        EhClockSample, EhEnvironment,
    },
    lifecycle::Effective,
};
use crate::Result;
use engine_core::{EngineWorld, InputState, progress::ProgressSave};
use engine_platform::wire::{
    ClockSample, DeviceClass, MAX_INT, Outcome, Platform, PreviousExit, Trust, UnsupportedReason,
};
use engine_platform_host::bindings::{Bindings, Channel, Profile};
use engine_platform_host::host::{INTERNAL_REQUEST_BASE, journal::Journal};
use engine_platform_host::port::{self, ProviderEvent, ResultEvent};
use engine_platform_host::{
    AppInfo, Capabilities, HostConfig, HostFact, HostMode, JournalWrite, LaunchInfo, Lifecycle,
    PlatformHost, PlatformProvider,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// What `PlatformHost::new` needs from the configuration (B2).
#[derive(Clone, Debug)]
#[allow(dead_code)] // `device_model` and `modules_json` are read by MH-09a
pub(crate) struct HostInfo {
    pub platform: u32,
    pub device_class: u32,
    pub build: u64,
    pub app_version: String,
    pub os_version: String,
    pub device_model: String,
    pub locale: String,
    pub modules_json: String,
}
/// The durable view captured with a progress write (B5, J3): the commit basis of that slot.
pub(crate) type CommitBasis = engine_platform::durable::DurableView;

/// B4: the inbound queue holds at most 256 messages and 4 MiB.
const MAX_QUEUE_MESSAGES: usize = 256;
/// B2: the journal beside the slot records.
const JOURNAL_FILE: &str = "platform.journal";
/// B5: a failed journal image that nothing newer supersedes is retried at most this often.
const JOURNAL_RETRY: Duration = Duration::from_millis(1_000);

/// The launch facts of an attach; `previous_exit` stays unknown until MH-07.
fn launch(cold: bool) -> LaunchInfo {
    LaunchInfo {
        cold,
        from_notification: None,
        previous_exit: PreviousExit::Unknown,
        adopted_cloud: false,
    }
}

/// True until the first `Services::new` of the process claims it (a cold launch).
static FIRST_HANDLE: AtomicBool = AtomicBool::new(true);

/// The provider of a host with no SDK modules: no service is available and every request
/// the game makes is answered `unsupported(platform)`.
#[derive(Default)]
struct NoModules {
    events: Vec<ProviderEvent>,
}
impl PlatformProvider for NoModules {
    fn capabilities(&self) -> Capabilities {
        Capabilities::none()
    }
    fn begin_session(&mut self, _: &port::BeginSession) {}
    fn dispatch(&mut self, r: &port::OutboundRequest) {
        // The driver finishes its own internal requests itself.
        if r.id < INTERNAL_REQUEST_BASE {
            self.events.push(ProviderEvent::Result(ResultEvent {
                id: r.id,
                outcome: Outcome::unsupported(UnsupportedReason::Platform),
            }));
        }
    }
    fn reconcile(&mut self, _: &port::Desired) {}
    fn effect(&mut self, _: &port::Effect) {}
    fn refresh(&mut self, _: &port::Refresh) {}
    fn finish(&mut self, _: &port::Finish) {}
    fn poll(&mut self, sink: &mut Vec<ProviderEvent>) {
        sink.append(&mut self.events);
    }
}

/// `PlatformHost` owns a `Box<dyn PlatformProvider>` and the trait has no `Send` bound
/// (EI-681), so the host is not `Send` although the handle moves from the prepare thread to
/// the binding thread (T2).
struct SendHost(PlatformHost);
// SAFETY: the only non-auto-`Send` part of `PlatformHost` is its provider. Outside tests it is
// always `NoModules` (a `Vec` of owned events); the driver holds no `Rc`, cell or raw pointer.
// Under `cfg(test)` it may be a single-threaded mock (`Services::with_provider`), and tests never
// move `Services` across threads.
unsafe impl Send for SendHost {}
impl std::ops::Deref for SendHost {
    type Target = PlatformHost;
    fn deref(&self) -> &PlatformHost {
        &self.0
    }
}
impl std::ops::DerefMut for SendHost {
    fn deref_mut(&mut self) -> &mut PlatformHost {
        &mut self.0
    }
}

pub(crate) struct Services {
    host: SendHost,
    /// The `saves/` directory that holds the journal.
    saves_dir: PathBuf,
    attached: bool,
    /// True from a successful `attach` until the first `before_step` has admitted its facts:
    /// the session's own `begin_away` has measured the time away by then.
    first_step_pending: bool,
    /// The `cold` value of the pending attach's `LaunchInfo`, kept for a re-attach.
    attach_cold: bool,
    /// Set by an ACTIVE entry, before the first step, since the pending attach.
    entered_active: bool,
    /// The host left ACTIVE again before the first step (EI-702).
    left_active: bool,
    /// `before_step` re-attaches before it admits anything (EI-702).
    reattach: bool,
    cold: bool,
    error: Option<String>,
    clock_samples: u32,
    last_clock: Option<ClockSample>,
    held_clock: Option<ClockSample>,
    /// A journal image whose write failed, kept for the next attempt.
    unwritten: Option<JournalWrite>,
    /// When the last journal write failed: `flush_journal` retries `unwritten` at most once per
    /// `JOURNAL_RETRY` after it (B5).
    failed_at: Option<Instant>,
    /// The monotonic clock of that throttle; tests inject their own.
    now: fn() -> Instant,
    journal_version: Option<u64>,
    journal_failures: u32,
    /// Successful journal writes by this handle, from any path.
    journal_writes: u64,
    dropped: u32,
}

/// B6: the sample as a `clock.sample` fact, `None` when out of range.
fn clock_fact(sample: &EhClockSample) -> Option<ClockSample> {
    let utc_ms = u64::try_from(sample.utc_ms)
        .ok()
        .filter(|v| *v <= MAX_INT)?;
    if sample.monotonic_ms > MAX_INT {
        return None;
    }
    // `c_char` is `u8` or `i8` by target.
    #[allow(clippy::unnecessary_cast)]
    let id: Vec<u8> = sample
        .boot_id
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    let boot = (!id.is_empty()).then(|| {
        let digest = Sha256::digest(&id);
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        uuid::Builder::from_custom_bytes(bytes).into_uuid()
    });
    Some(ClockSample {
        utc_ms,
        utc_offset_min: sample.utc_offset_min,
        monotonic_ms: sample.monotonic_ms,
        boot,
        trust: Trust::Device,
    })
}

impl Services {
    pub fn new(data_dir: &Path, info: &HostInfo) -> Result<Self> {
        Self::build(
            data_dir,
            info,
            Bindings::default(),
            Box::new(NoModules::default()),
        )
    }
    /// A handle around a test provider (MH-07b), with the bindings its requests resolve through.
    #[cfg(test)]
    pub(crate) fn with_provider(
        data_dir: &Path,
        info: &HostInfo,
        bindings: Bindings,
        provider: Box<dyn PlatformProvider>,
    ) -> Result<Self> {
        Self::build(data_dir, info, bindings, provider)
    }
    fn build(
        data_dir: &Path,
        info: &HostInfo,
        bindings: Bindings,
        provider: Box<dyn PlatformProvider>,
    ) -> Result<Self> {
        let saves_dir = data_dir.join("saves");
        let (platform, platform_name) = match info.platform {
            EH_PLATFORM_IOS => (Platform::Ios, "ios"),
            EH_PLATFORM_ANDROID => (Platform::Android, "android"),
            _ => (Platform::Desktop, "desktop"),
        };
        // `host.session` requires a non-empty `os`; the winit dev route leaves it empty.
        let os = if info.os_version.is_empty() {
            platform_name.to_owned()
        } else {
            info.os_version.clone()
        };
        let config = HostConfig {
            mode: HostMode::Live,
            platform,
            channel: Channel::Internal,
            profile: if cfg!(debug_assertions) {
                Profile::Dev
            } else {
                Profile::Release
            },
            budget_messages: 8,
            bindings,
            app: AppInfo {
                app_version: info.app_version.clone(),
                build: info.build,
                os,
                device_class: match info.device_class {
                    1 => DeviceClass::Phone,
                    2 => DeviceClass::Tablet,
                    3 => DeviceClass::Desktop,
                    _ => DeviceClass::Unknown,
                },
                locale: info.locale.clone(),
                test_mode: false,
            },
            entropy: *Uuid::new_v4().as_bytes(),
        };
        // An unreadable or corrupt journal gives a fresh one inside the driver.
        let journal = fs::read(saves_dir.join(JOURNAL_FILE)).ok();
        let mut host = PlatformHost::new(config, journal, provider).map_err(|e| e.to_string())?;
        // L1: a new handle starts INACTIVE.
        host.host_fact(HostFact::Lifecycle(Lifecycle::Inactive));
        Ok(Self {
            host: SendHost(host),
            saves_dir,
            attached: false,
            first_step_pending: false,
            attach_cold: false,
            entered_active: false,
            left_active: false,
            reattach: false,
            cold: FIRST_HANDLE.swap(false, Ordering::Relaxed),
            error: None,
            clock_samples: 0,
            last_clock: None,
            held_clock: None,
            unwritten: None,
            failed_at: None,
            now: Instant::now,
            journal_version: None,
            journal_failures: 0,
            journal_writes: 0,
            dropped: 0,
        })
    }
    /// The binding call (B2): the clock sample, then the session. A game the empty bindings do
    /// not satisfy keeps running unattached, with no offline credit.
    pub fn attach(&mut self, world: &EngineWorld, cb: &mut Callbacks) -> Result<()> {
        self.attached = false;
        self.first_step_pending = false;
        self.entered_active = false;
        self.left_active = false;
        self.reattach = false;
        if engine_platform::view(world).is_none() {
            cb.log(
                EH_LOG_INFO,
                "platform host: the game has no platform plugin",
            );
            return Ok(());
        }
        self.clock_sample(cb.read_clock());
        self.attach_cold = self.cold;
        match self.host.attach(world, launch(self.cold)) {
            Ok(()) => {
                self.attached = true;
                self.first_step_pending = true;
                self.error = None;
            }
            Err(error) => {
                let message = error.to_string();
                cb.log(
                    EH_LOG_WARN,
                    &format!("platform host: attach failed: {message}"),
                );
                self.error = Some(message);
            }
        }
        self.cold = false;
        Ok(())
    }
    /// B1, B4: one inbound `engine.platform.port@1` message, already bounded to 64 KiB by the ABI.
    pub fn enqueue(&mut self, json: &[u8]) -> Result<u32> {
        let text = std::str::from_utf8(json).map_err(|_| "service event is not UTF-8")?;
        engine_model::parse_unique_json(text, 64 * 1024)?;
        if self.dropped as usize >= MAX_QUEUE_MESSAGES {
            return Ok(EH_BUSY);
        }
        self.dropped += 1;
        Ok(EH_OK)
    }
    /// H3: every frame, every state, and every `engine_host_poll`. A grant the provider delivers
    /// here is on disk before the call returns (B5).
    pub fn pump(&mut self, world: &EngineWorld, host_ms: u64, cb: &mut Callbacks) -> Result<()> {
        if std::mem::take(&mut self.dropped) > 0 {
            cb.log(
                EH_LOG_INFO,
                "port event(s) dropped: no platform provider is registered",
            );
        }
        if self.attached {
            self.host.pump(world, host_ms).map_err(|e| e.to_string())?;
        }
        self.flush_journal();
        Ok(())
    }
    pub fn before_step(
        &mut self,
        world: &EngineWorld,
        input: &mut InputState,
        host_ms: u64,
    ) -> Result<()> {
        if self.attached {
            if std::mem::take(&mut self.reattach) {
                self.host
                    .attach(world, launch(self.attach_cold))
                    .map_err(|e| e.to_string())?;
            }
            self.host
                .before_step(world, input, host_ms)
                .map_err(|e| e.to_string())?;
            self.first_step_pending = false;
        }
        Ok(())
    }
    pub fn after_step(
        &mut self,
        world: &EngineWorld,
        host_ms: u64,
        _cb: &mut Callbacks,
    ) -> Result<()> {
        if self.attached {
            self.host
                .after_step(world, host_ms)
                .map_err(|e| e.to_string())?;
        }
        // A grant `before_step` polled mid-frame (B5).
        self.flush_journal();
        Ok(())
    }
    pub fn step_failed(&mut self) {
        if self.attached {
            self.host.step_failed();
        }
        // A grant polled by the faulted step's `before_step`: this handle never polls again.
        self.flush_journal();
    }
    pub fn suspend(&mut self, world: &EngineWorld) -> Result<()> {
        if self.attached {
            self.host.suspend(world).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    /// L4-L6: the effective state changed.
    pub fn lifecycle(&mut self, to: Effective) {
        if self.first_step_pending {
            if to == Effective::Active {
                self.entered_active = true;
            } else if self.entered_active {
                self.left_active = true;
            }
        }
        self.host.host_fact(HostFact::Lifecycle(match to {
            Effective::Active => Lifecycle::Active,
            Effective::Inactive => Lifecycle::Inactive,
            Effective::Obscured => Lifecycle::Obscured,
            Effective::Background => Lifecycle::Background,
        }));
    }
    /// L6: `lifecycle.resumed` makes the world forget its clock sample and measure the time away
    /// from the next `clock.sample` (`engine_platform` `begin_away`), so the fresh sample read at
    /// ACTIVE entry (`hold_clock`) travels after it.
    ///
    /// On a cold relaunch the first ACTIVE entry arrives before any step, with the session and
    /// its sample from `attach` still queued: the session's `begin_away` has measured the away
    /// from the restored `last_seen`, and a `Resumed` would reset that baseline to the sample, so
    /// the held sample then travels as a plain clock sample.
    ///
    /// A later ACTIVE entry still before the first step (the host left ACTIVE while loading)
    /// makes the held sample the driver's clock and re-attaches with the same launch info
    /// before that step (EI-702): the attach drops the unadmitted session and samples, so the
    /// world measures one away from the restored `last_seen` to the latest sample.
    pub fn resumed(&mut self) {
        if !self.first_step_pending {
            self.host.host_fact(HostFact::Resumed {
                from_notification: None,
            });
        } else if self.left_active {
            self.reattach = true;
        }
        if let Some(fact) = self.held_clock.take() {
            self.apply_clock(fact);
        }
    }
    /// B6: a fresh `clock.sample`; a missing or out-of-range sample is dropped.
    pub fn clock_sample(&mut self, sample: Option<EhClockSample>) {
        if let Some(fact) = sample.as_ref().and_then(clock_fact) {
            self.apply_clock(fact);
        }
    }
    /// The sample of an ACTIVE entry, queued by the `resumed` that follows it.
    pub fn hold_clock(&mut self, sample: Option<EhClockSample>) {
        self.held_clock = sample.as_ref().and_then(clock_fact);
    }
    fn apply_clock(&mut self, fact: ClockSample) {
        self.host.host_fact(HostFact::Clock(fact));
        self.clock_samples = self.clock_samples.saturating_add(1);
        self.last_clock = Some(fact);
    }
    pub fn environment(&mut self, _env: &EhEnvironment) {}
    /// L2: true while a provider overlay is open. Always false until MH-09a / MH-10.
    pub fn overlay_open(&self) -> bool {
        false
    }
    pub fn take_flush_request(&mut self) -> Option<u64> {
        None
    }
    /// The basis of a progress capture, from the same world; `None` without the platform plugin.
    pub fn commit_basis(&self, world: &EngineWorld) -> Option<CommitBasis> {
        engine_platform::durable::durable_view(world)
    }
    /// The basis of progress bytes this process did not capture; `None` when the envelope
    /// carries no platform view.
    pub fn basis_of_progress(&self, save: &ProgressSave) -> Option<CommitBasis> {
        engine_platform_host::durable_view_of_progress(save)
    }
    /// J3, J5(c): one save job's successful progress writes, after its exact slot and
    /// `mobile-host.json` are settled; then the journal (MH-07 R3 f, point 3).
    pub fn committed(&mut self, writes: &[(u8, CommitBasis)]) -> Result<()> {
        let views: Vec<(u8, &CommitBasis)> =
            writes.iter().map(|(slot, view)| (*slot, view)).collect();
        let result = self.host.committed(&views).map_err(|e| e.to_string());
        self.write_journal();
        result
    }
    /// J5(a): the progress slots a restore found on disk (empty after START_NEW); then the
    /// journal (MH-07 R3 f, point 2).
    pub fn restorable_slots(&mut self, slots: &[(u8, CommitBasis)]) -> Result<()> {
        let views: Vec<(u8, &CommitBasis)> =
            slots.iter().map(|(slot, view)| (*slot, view)).collect();
        let result = self
            .host
            .restorable_slots(&views)
            .map_err(|e| e.to_string());
        self.write_journal();
        result
    }
    /// Written on the engine thread right after a save job is enqueued, after `restorable_slots`
    /// and after each job's `committed` (MH-07 R3 f). A failure keeps the image for the next call
    /// and is counted; it never returns an error.
    pub fn write_journal(&mut self) {
        let fresh = self.host.take_journal_write();
        let failing = self.unwritten.is_some();
        if fresh.is_some() {
            self.unwritten = None;
        }
        // A fresh journal is not dirty, so the driver never writes the instance id by itself.
        let seed = || {
            let mut journal = Journal::fresh(self.host.instance());
            journal.mark_dirty();
            journal.take_write()
        };
        let Some(image) = fresh.or_else(|| self.unwritten.take()).or_else(|| {
            (!self.saves_dir.join(JOURNAL_FILE).is_file())
                .then(seed)
                .flatten()
        }) else {
            return;
        };
        self.persist_journal(image, failing);
    }
    /// B5: the journal image the driver offers, written before the frame or poll call that
    /// journaled it returns. It never stats the file and never seeds it (the three MH-07 points
    /// do); a clean journal costs the driver's dirty check and one `Option` check. A failed image
    /// is retried when a newer one supersedes it, otherwise at most once per `JOURNAL_RETRY`.
    fn flush_journal(&mut self) {
        let failing = self.unwritten.is_some();
        let fresh = self.host.take_journal_write();
        if fresh.is_none() && !(failing && self.retry_due()) {
            return;
        }
        // A fresh image supersedes the failed one.
        let Some(image) = fresh.or_else(|| self.unwritten.take()) else {
            return;
        };
        self.unwritten = None;
        self.persist_journal(image, failing);
    }
    fn retry_due(&self) -> bool {
        self.failed_at
            .is_none_or(|at| (self.now)().saturating_duration_since(at) >= JOURNAL_RETRY)
    }
    /// Write `image` atomically into `saves/` and record the outcome. A failure keeps the image
    /// and is counted; only the first failure of a failing run is logged.
    fn persist_journal(&mut self, image: JournalWrite, failing: bool) {
        let written = fs::create_dir_all(&self.saves_dir)
            .map_err(|e| e.to_string())
            .and_then(|()| {
                crate::lab_core::write_atomic_bytes(&self.saves_dir, JOURNAL_FILE, &image.bytes)
            });
        match written {
            Ok(()) => {
                self.host.journal_persisted(image.version);
                self.journal_version = Some(image.version);
                self.journal_writes += 1;
                self.failed_at = None;
            }
            Err(error) => {
                if !failing {
                    eprintln!("engine-mobile: journal write failed: {error}");
                }
                self.journal_failures += 1;
                self.failed_at = Some((self.now)());
                self.unwritten = Some(image);
            }
        }
    }
    pub fn report(&self) -> Value {
        json!({
            "attached": self.attached,
            "error": self.error,
            "instance": self.host.instance().to_string(),
            "clock_samples": self.clock_samples,
            "last_clock": self.last_clock,
            "journal_version": self.journal_version,
            "journal_failures": self.journal_failures,
            "journal_writes": self.journal_writes,
        })
    }
}

#[cfg(test)]
#[path = "services_tests.rs"]
mod tests;
