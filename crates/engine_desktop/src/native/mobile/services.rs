//! Platform services (H3, H7.3, H7.6; MH-09a1, MH-09a). One `PlatformHost` whose provider is
//! the shell's SDK modules over the Engine Embedding ABI: outbound port messages leave through
//! `service_request`, one service each (B1, B3), and inbound events wait in a bounded queue
//! (B4) that the driver drains at every frame and poll. It delivers the session, the clock
//! samples and the lifecycle, resumed and environment facts to the world, keeps the journal at
//! `saves/platform.journal`, tracks the provider overlay (L2) and hands `persistence.flush` to
//! the saves.
mod overlay;
mod port_provider;
mod route;

#[cfg(test)]
mod fuzz;

use super::{
    ffi::{
        Callbacks, EH_BUSY, EH_ENV_LOW_POWER, EH_ENV_REDUCE_MOTION, EH_LOG_INFO, EH_LOG_WARN,
        EH_OK, EH_PLATFORM_ANDROID, EH_PLATFORM_IOS, EhClockSample, EhEnvironment,
    },
    lifecycle::Effective,
};
use crate::Result;
use engine_core::{EngineWorld, InputState, progress::ProgressSave};
use engine_platform::wire::{
    ClockSample, DeviceClass, HostEnvironment, MAX_INT, Platform, PreviousExit, Service, Trust,
};
use engine_platform_host::bindings::{Bindings, Channel, Profile};
use engine_platform_host::host::journal::Journal;
use engine_platform_host::mock::{MockHandle, MockPolicy, MockProvider};
use engine_platform_host::{
    AppInfo, HostConfig, HostFact, HostMode, JournalWrite, LaunchInfo, Lifecycle, PlatformHost,
    PlatformProvider,
};
use port_provider::{Bridge, PortProvider, Shared, lock, service_name};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

/// What `PlatformHost::new` needs from the configuration and the package (B2).
#[derive(Clone, Debug)]
#[allow(dead_code)] // `device_model` is read by MH-15b's share sheet
pub(crate) struct HostInfo {
    pub platform: u32,
    pub device_class: u32,
    pub build: u64,
    pub app_version: String,
    pub os_version: String,
    pub device_model: String,
    pub locale: String,
    pub modules_json: String,
    /// The verified package's `player/platform.json` (PS-6a), when it has one.
    pub platform_json: Option<Vec<u8>>,
    /// `saves/mobile-host.json`'s `last_exit` at prepare (B7).
    pub previous_exit: Option<String>,
    /// EI-791: `ENGINE_PLATFORM_ENTROPY` of a development build, else a fresh random value.
    pub entropy: Option<[u8; 16]>,
}
/// The durable view captured with a progress write (B5, J3): the commit basis of that slot.
pub(crate) type CommitBasis = engine_platform::durable::DurableView;

/// B2: the journal beside the slot records.
const JOURNAL_FILE: &str = "platform.journal";
/// B5: a failed journal image that nothing newer supersedes is retried at most this often.
const JOURNAL_RETRY: Duration = Duration::from_millis(1_000);
/// B6: ACTIVE stepping between two clock samples.
const CLOCK_CADENCE_MS: u64 = 60_000;
/// B10: the wall clock of a mock tape's first pump unless the hook names one.
const MOCK_UTC_MS: u64 = 1_767_225_600_000;
const MAX_PLATFORM_JSON: usize = 1024 * 1024;

/// The launch facts of an attach.
fn launch(cold: bool, previous_exit: PreviousExit) -> LaunchInfo {
    LaunchInfo {
        cold,
        from_notification: None,
        previous_exit,
        adopted_cloud: false,
    }
}

/// B7: `last_exit` of `saves/mobile-host.json` as `launch.previous_exit`.
fn previous_exit(last_exit: Option<&str>) -> PreviousExit {
    match last_exit {
        Some("background_saved") => PreviousExit::Clean,
        _ => PreviousExit::Unknown,
    }
}

/// EI-791: with development diagnostics, `ENGINE_PLATFORM_ENTROPY` (exactly 32 hex digits)
/// replaces the random entropy of `HostConfig`; release builds ignore it.
pub(crate) fn entropy_override(dev: bool, value: Option<&str>) -> Result<Option<[u8; 16]>> {
    let Some(text) = value.filter(|_| dev) else {
        return Ok(None);
    };
    let invalid = || format!("ENGINE_PLATFORM_ENTROPY must be 32 hex digits, got {text:?}");
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let mut bytes = [0u8; 16];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).map_err(|_| invalid())?;
    }
    Ok(Some(bytes))
}

/// The bindings, channel and profile of `player/platform.json` (PS-6a): the `Bindings` fields
/// plus `profile` and `channel`, parsed like the web host's.
struct Packaged {
    bindings: Bindings,
    channel: Channel,
    profile: Profile,
}
fn parse_platform_json(bytes: &[u8]) -> Result<Packaged> {
    let invalid = |e: String| format!("invalid player/platform.json: {e}");
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("not UTF-8".into()))?;
    let mut value = engine_model::parse_unique_json(text, MAX_PLATFORM_JSON).map_err(invalid)?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| invalid("not an object".into()))?;
    let profile = object
        .remove("profile")
        .map(serde_json::from_value::<Profile>)
        .transpose()
        .map_err(|e| invalid(format!("profile: {e}")))?;
    let channel = object
        .remove("channel")
        .map(serde_json::from_value::<Channel>)
        .transpose()
        .map_err(|e| invalid(format!("channel: {e}")))?;
    let bindings: Bindings =
        serde_json::from_value(value).map_err(|e| invalid(format!("bindings: {e}")))?;
    Ok(Packaged {
        bindings,
        profile: profile.unwrap_or(Profile::Release),
        channel: channel.unwrap_or(Channel::Store),
    })
}

/// B8, R4: the services `modules_json` (already shape-checked by the ABI) lists. A name that is
/// not a service is noted and ignored; `cloud` and `network_time` are never served on mobile in
/// version 1.
fn served_services(modules_json: &str, notes: &mut Vec<String>) -> BTreeSet<Service> {
    let mut served = BTreeSet::new();
    if modules_json.trim().is_empty() {
        return served;
    }
    let Ok(value) = serde_json::from_str::<Value>(modules_json) else {
        notes.push("modules_json is not JSON: no module is served".into());
        return served;
    };
    let names = value["modules"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|module| module["services"].as_array().into_iter().flatten());
    for name in names {
        match serde_json::from_value::<Service>(name.clone()) {
            Ok(Service::Cloud | Service::NetworkTime) => notes.push(format!(
                "module service {name} is unsupported on mobile in version 1"
            )),
            Ok(service) => {
                served.insert(service);
            }
            Err(_) => notes.push(format!("module service {name} is not a platform service")),
        }
    }
    served
}

/// True until the first `Services::new` of the process claims it (a cold launch).
static FIRST_HANDLE: AtomicBool = AtomicBool::new(true);

/// B10: a mock tape's provider clock; `latency_ticks` counts pumps.
struct MockClock {
    handle: MockHandle,
    pumps: u64,
    utc_ms: u64,
}

/// `PlatformHost` owns a `Box<dyn PlatformProvider>` and the trait has no `Send` bound
/// (EI-681), so the host is not `Send` although the handle moves from the prepare thread to
/// the binding thread (T2).
struct SendHost {
    host: PlatformHost,
    mock: Option<MockClock>,
}
// SAFETY: the only non-auto-`Send` parts are the provider and the mock clock. Outside tests the
// provider is `PortProvider`, whose shared state is an `Arc<Mutex<Bridge>>` (`Send`); the driver
// holds no `Rc`, cell or raw pointer. A `MockProvider` and its `Rc` `MockHandle` (kept here) are
// installed only by the `#[doc(hidden)]` `debug_platform_mock` hook, in the single-threaded embed
// driver and test binary, before the binding call; and under `cfg(test)`
// (`Services::with_provider`), whose tests never move `Services` across threads.
unsafe impl Send for SendHost {}
impl std::ops::Deref for SendHost {
    type Target = PlatformHost;
    fn deref(&self) -> &PlatformHost {
        &self.host
    }
}
impl std::ops::DerefMut for SendHost {
    fn deref_mut(&mut self) -> &mut PlatformHost {
        &mut self.host
    }
}

/// How a handle's driver is set up: the platform it resolves bindings for and its provider.
struct Setup {
    platform: Platform,
    packaged: Packaged,
    provider: Option<Box<dyn PlatformProvider>>,
    mock: Option<MockClock>,
}

/// The JSON of `debug_platform_mock` (B10).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MockRequest {
    policy: Option<Value>,
    platform: Option<Value>,
    utc_ms: Option<u64>,
}

pub(crate) struct Services {
    host: SendHost,
    /// What prepare passed, kept for `debug_platform_mock`.
    info: HostInfo,
    data_dir: PathBuf,
    /// The `saves/` directory that holds the journal.
    saves_dir: PathBuf,
    /// Shared with the `PortProvider` (unused with a test or mock provider).
    bridge: Shared,
    channel: Channel,
    profile: Profile,
    attached: bool,
    /// True from a successful `attach` until the first `before_step` has admitted its facts:
    /// the session's own `begin_away` has measured the time away by then.
    first_step_pending: bool,
    /// The `cold` value of the pending attach's `LaunchInfo`, kept for a re-attach.
    attach_cold: bool,
    /// B7: `previous_exit` of the first attach of this handle; later attaches send `unknown`.
    previous_exit: PreviousExit,
    /// The `previous_exit` of the pending attach, kept for the EI-702 re-attach.
    attach_exit: PreviousExit,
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
    /// B6: `host_ms` of the first `after_step` since the last sample; `None` until it runs.
    cadence_from: Option<u64>,
    /// E1: the environment fact last sent.
    environment: Option<HostEnvironment>,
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
    let mut id_buf = [0u8; 64];
    let mut id_len = 0usize;
    for &c in &sample.boot_id {
        if c == 0 {
            break;
        }
        #[allow(clippy::unnecessary_cast)]
        {
            id_buf[id_len] = c as u8;
        }
        id_len += 1;
    }
    let id = &id_buf[..id_len];
    let boot = (!id.is_empty()).then(|| {
        let digest = Sha256::digest(id);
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
        let packaged = match &info.platform_json {
            Some(bytes) => parse_platform_json(bytes)?,
            None => Packaged {
                bindings: Bindings::default(),
                channel: Channel::Internal,
                profile: if cfg!(debug_assertions) {
                    Profile::Dev
                } else {
                    Profile::Release
                },
            },
        };
        let platform = match info.platform {
            EH_PLATFORM_IOS => Platform::Ios,
            EH_PLATFORM_ANDROID => Platform::Android,
            _ => Platform::Desktop,
        };
        Self::build(
            data_dir,
            info,
            Setup {
                platform,
                packaged,
                provider: None,
                mock: None,
            },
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
        let platform = match info.platform {
            EH_PLATFORM_IOS => Platform::Ios,
            EH_PLATFORM_ANDROID => Platform::Android,
            _ => Platform::Desktop,
        };
        Self::build(
            data_dir,
            info,
            Setup {
                platform,
                packaged: Packaged {
                    bindings,
                    channel: Channel::Internal,
                    profile: if cfg!(debug_assertions) {
                        Profile::Dev
                    } else {
                        Profile::Release
                    },
                },
                provider: Some(provider),
                mock: None,
            },
        )
    }
    /// B10 (`debug_platform_mock`): this handle rebuilt before the binding call, in
    /// `HostMode::Live` on the same journal. With `policy`, the shared `MockProvider` on
    /// `Platform::Mock` with the given `platform` bindings; without, the `PortProvider` on
    /// `Platform::Android` with `platform` or the packaged bindings.
    pub fn debug_mock(&self, json: &str) -> Result<Self> {
        let value = engine_model::parse_unique_json(json, 2 * MAX_PLATFORM_JSON)?;
        let request: MockRequest =
            serde_json::from_value(value).map_err(|e| format!("platform mock: {e}"))?;
        let platform = request
            .platform
            .map(|value| parse_platform_json(&serde_json::to_vec(&value).unwrap_or_default()))
            .transpose()?;
        let setup = match request.policy {
            Some(policy) => {
                let policy =
                    MockPolicy::from_json(&serde_json::to_vec(&policy).unwrap_or_default())
                        .map_err(|e| e.to_string())?;
                let packaged = platform.ok_or("platform mock: a policy needs `platform`")?;
                let (provider, handle) = MockProvider::new(policy).map_err(|e| e.to_string())?;
                Setup {
                    platform: Platform::Mock,
                    packaged,
                    provider: Some(Box::new(provider)),
                    mock: Some(MockClock {
                        handle,
                        pumps: 0,
                        utc_ms: request.utc_ms.unwrap_or(MOCK_UTC_MS),
                    }),
                }
            }
            None => {
                let packaged = match platform {
                    Some(packaged) => packaged,
                    None => match &self.info.platform_json {
                        Some(bytes) => parse_platform_json(bytes)?,
                        None => Packaged {
                            bindings: Bindings::default(),
                            channel: self.channel,
                            profile: self.profile,
                        },
                    },
                };
                Setup {
                    platform: Platform::Android,
                    packaged,
                    provider: None,
                    mock: None,
                }
            }
        };
        let mut rebuilt = Self::build(&self.data_dir, &self.info, setup)?;
        rebuilt.cold = self.cold;
        Ok(rebuilt)
    }
    fn build(data_dir: &Path, info: &HostInfo, setup: Setup) -> Result<Self> {
        let saves_dir = data_dir.join("saves");
        let platform_name = match setup.platform {
            Platform::Ios => "ios",
            Platform::Android => "android",
            Platform::Mock => "mock",
            _ => "desktop",
        };
        // `host.session` requires a non-empty `os`; the winit dev route leaves it empty.
        let os = if info.os_version.is_empty() {
            platform_name.to_owned()
        } else {
            info.os_version.clone()
        };
        let Packaged {
            bindings,
            channel,
            profile,
        } = setup.packaged;
        let mut notes = Vec::new();
        let bridge: Shared = Arc::new(Mutex::new(Bridge {
            served: served_services(&info.modules_json, &mut notes),
            notes,
            ..Bridge::default()
        }));
        let provider = setup
            .provider
            .unwrap_or_else(|| Box::new(PortProvider(bridge.clone())));
        let config = HostConfig {
            mode: HostMode::Live,
            platform: setup.platform,
            channel,
            profile,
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
                test_mode: matches!(channel, Channel::Lab | Channel::Panel),
            },
            entropy: info.entropy.unwrap_or_else(|| *Uuid::new_v4().as_bytes()),
        };
        // An unreadable or corrupt journal gives a fresh one inside the driver.
        let journal = fs::read(saves_dir.join(JOURNAL_FILE)).ok();
        let mut host = PlatformHost::new(config, journal, provider).map_err(|e| e.to_string())?;
        // L1: a new handle starts INACTIVE.
        host.host_fact(HostFact::Lifecycle(Lifecycle::Inactive));
        Ok(Self {
            host: SendHost {
                host,
                mock: setup.mock,
            },
            info: info.clone(),
            data_dir: data_dir.to_owned(),
            saves_dir,
            bridge,
            channel,
            profile,
            attached: false,
            first_step_pending: false,
            attach_cold: false,
            previous_exit: previous_exit(info.previous_exit.as_deref()),
            attach_exit: PreviousExit::Unknown,
            entered_active: false,
            left_active: false,
            reattach: false,
            cold: FIRST_HANDLE.swap(false, Ordering::Relaxed),
            error: None,
            clock_samples: 0,
            last_clock: None,
            held_clock: None,
            cadence_from: None,
            environment: None,
            unwritten: None,
            failed_at: None,
            now: Instant::now,
            journal_version: None,
            journal_failures: 0,
            journal_writes: 0,
        })
    }
    /// The binding call (B2): the clock sample, then the session. A game the bindings do not
    /// satisfy keeps running unattached, with no offline credit. Every attach closes the
    /// overlay (L2); the `begin_session` messages leave before it returns.
    pub fn attach(&mut self, world: &EngineWorld, cb: &mut Callbacks) -> Result<()> {
        self.attached = false;
        self.first_step_pending = false;
        self.entered_active = false;
        self.left_active = false;
        self.reattach = false;
        lock(&self.bridge).overlay.attach();
        if engine_platform::view(world).is_none() {
            cb.log(
                EH_LOG_INFO,
                "platform host: the game has no platform plugin",
            );
            self.log_notes(cb);
            return Ok(());
        }
        self.clock_sample(cb.read_clock());
        self.attach_cold = self.cold;
        // B7: only the first attach of the launch reports the previous exit (Optional 9).
        self.attach_exit = std::mem::replace(&mut self.previous_exit, PreviousExit::Unknown);
        match self.host.attach(world, launch(self.cold, self.attach_exit)) {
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
        self.log_notes(cb);
        self.drain_outbox(cb);
        Ok(())
    }
    /// B1, B4: one inbound `engine.platform.port@1` message, already bounded to 64 KiB by the ABI.
    /// `EH_BUSY` past 256 pending messages or 4 MiB.
    pub fn enqueue(&mut self, json: &[u8]) -> Result<u32> {
        let text = std::str::from_utf8(json).map_err(|_| "service event is not UTF-8")?;
        engine_model::parse_unique_json(text, 64 * 1024)?;
        Ok(if lock(&self.bridge).enqueue(json) {
            EH_OK
        } else {
            EH_BUSY
        })
    }
    /// H3: every frame, every state, and every `engine_host_poll`. The inbound queue drains into
    /// the driver, and a grant it delivers here is on disk before the call returns (B5). With no
    /// attached session the queue is discarded and counted.
    pub fn pump(&mut self, world: &EngineWorld, host_ms: u64, cb: &mut Callbacks) -> Result<()> {
        if let Some(clock) = self.host.mock.as_mut() {
            clock.pumps += 1;
            clock
                .handle
                .set_clock(clock.pumps, clock.utc_ms + clock.pumps * 1000 / 60);
        }
        if self.attached {
            self.host.pump(world, host_ms).map_err(|e| e.to_string())?;
            lock(&self.bridge).overlay.prune(world);
        } else {
            lock(&self.bridge).discard_inbox();
        }
        self.flush_journal();
        self.log_notes(cb);
        self.drain_outbox(cb);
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
                    .attach(world, launch(self.attach_cold, self.attach_exit))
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
        cb: &mut Callbacks,
    ) -> Result<()> {
        if self.attached {
            self.host
                .after_step(world, host_ms)
                .map_err(|e| e.to_string())?;
            lock(&self.bridge).overlay.prune(world);
            // B6: a fresh sample every 60 s of ACTIVE stepping, measured on host time.
            match self.cadence_from {
                None => self.cadence_from = Some(host_ms),
                Some(from) if host_ms.saturating_sub(from) >= CLOCK_CADENCE_MS => {
                    self.clock_sample(cb.read_clock());
                    self.cadence_from = None;
                }
                Some(_) => {}
            }
        }
        // A grant `before_step` polled mid-frame (B5).
        self.flush_journal();
        self.log_notes(cb);
        self.drain_outbox(cb);
        Ok(())
    }
    pub fn step_failed(&mut self) {
        if self.attached {
            self.host.step_failed();
        }
        // A grant polled by the faulted step's `before_step`: this handle never polls again.
        self.flush_journal();
    }
    /// L4: the forced full reconcile of every exit from ACTIVE leaves before this returns.
    pub fn suspend(&mut self, world: &EngineWorld, cb: &mut Callbacks) -> Result<()> {
        if self.attached {
            self.host.suspend(world).map_err(|e| e.to_string())?;
        }
        self.drain_outbox(cb);
        Ok(())
    }
    /// B1: every queued outbound message through `service_request`, in order. A failed call is
    /// logged and counted, never a fault.
    fn drain_outbox(&mut self, cb: &mut Callbacks) {
        let messages: Vec<(Service, Vec<u8>)> = lock(&self.bridge).outbox.drain(..).collect();
        if messages.is_empty() {
            return;
        }
        let (mut sent, mut failed) = (0, 0);
        for (service, bytes) in messages {
            match cb.service_request(&service_name(service), &bytes) {
                Ok(()) => sent += 1,
                Err(error) => {
                    failed += 1;
                    cb.log(
                        EH_LOG_WARN,
                        &format!("service_request {}: {error}", service_name(service)),
                    );
                }
            }
        }
        let mut bridge = lock(&self.bridge);
        bridge.counts.sent += sent;
        bridge.counts.failed += failed;
    }
    /// The bridge's notes (rejected events, ignored capabilities), one log line each.
    fn log_notes(&mut self, cb: &mut Callbacks) {
        let notes = std::mem::take(&mut lock(&self.bridge).notes);
        for note in notes {
            cb.log(EH_LOG_INFO, &format!("platform host: {note}"));
        }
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
        if to == Effective::Active {
            // B6: time outside ACTIVE never counts towards the cadence.
            self.cadence_from = None;
        }
        lock(&self.bridge).overlay.lifecycle(to);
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
        // B6: the cadence counts from the next step after any sample.
        self.cadence_from = None;
        self.clock_samples = self.clock_samples.saturating_add(1);
        self.last_clock = Some(fact);
    }
    /// E1: the `host.environment` fact, sent when low power, reduced motion or the text scale
    /// changed (the first call always sends). Thermal state never becomes a fact.
    pub fn environment(&mut self, env: &EhEnvironment) {
        let fact = HostEnvironment {
            reduce_motion: env.flags & EH_ENV_REDUCE_MOTION != 0,
            text_scale_percent: env.text_scale_percent.clamp(50, 400) as u16,
            low_power: env.flags & EH_ENV_LOW_POWER != 0,
        };
        if self.environment != Some(fact) {
            self.environment = Some(fact);
            self.host.host_fact(HostFact::Environment(fact));
        }
    }
    /// L2: true while a provider overlay is open.
    pub fn overlay_open(&self) -> bool {
        lock(&self.bridge).overlay.open()
    }
    /// B3 last row: the id of a dispatched `persistence.flush`, once.
    pub fn take_flush_request(&mut self) -> Option<u64> {
        lock(&self.bridge).flush.take()
    }
    /// The save job of a `persistence.flush` finished: `committed{tick}` with the capture's tick,
    /// or `failed{io}`; the next `pump` resolves it.
    pub fn flush_settled(&mut self, id: u64, tick: std::result::Result<u64, ()>) {
        lock(&self.bridge).flush_settled(id, tick);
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
        let bridge = lock(&self.bridge);
        let counts = bridge.counts;
        let requests: Vec<Value> = self
            .host
            .request_log()
            .iter()
            .map(|r| {
                json!({"id": r.id, "kind": r.kind, "placement": r.placement,
                    "unit_id": r.unit_id, "test_unit": r.test_unit})
            })
            .collect();
        json!({
            "attached": self.attached,
            "error": self.error,
            "instance": self.host.instance().to_string(),
            "clock_samples": self.clock_samples,
            "last_clock": self.last_clock,
            "journal_version": self.journal_version,
            "journal_failures": self.journal_failures,
            "journal_writes": self.journal_writes,
            "channel": self.channel,
            "profile": self.profile,
            "served": bridge.served.iter().map(|s| service_name(*s)).collect::<Vec<_>>(),
            "requests": requests,
            "inbound": {"accepted": counts.accepted, "rejected": counts.rejected,
                "busy": counts.busy, "discarded": counts.discarded},
            "outbound": {"sent": counts.sent, "unrouted": counts.unrouted, "failed": counts.failed},
            "overlay_open": bridge.overlay.open(),
            "flush": {"requested": counts.flush_requested, "committed": counts.flush_committed,
                "failed": counts.flush_failed},
        })
    }
}

#[cfg(test)]
#[path = "services_tests.rs"]
mod tests;
