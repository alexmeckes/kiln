//! `MockHost` (the real `PlatformHost` in `Mock` mode around a [`MockProvider`], with
//! in-memory journal and progress storage) and [`drive`].
use super::{
    BOOT_UPTIME_MS, MAX_CLOCK_MS, MockCall, MockError, MockHandle, MockPolicy, MockProvider,
    MockStore,
};
use crate::bindings::{Bindings, Channel, Profile};
use crate::{AppInfo, HostConfig, HostFact, HostMode, LaunchInfo, LoggedRequest, PlatformHost};
use engine_core::progress::ProgressSave;
use engine_core::{Checkpoint, Engine, InputMessage, InputState};
use engine_platform::durable::DurableView;
use engine_platform::state::{Desired, Inbox, PlatformState, Requests};
use engine_platform::wire::{ClockSample, DeviceClass, HostEnvironment};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The mock's host clock: 60 ticks per second.
pub fn host_ms_of_tick(tick: u64) -> u64 {
    tick * 1000 / 60
}

/// The grants a world's history holds, for the harness's oracles: reward `(instance, seq)`
/// pairs and the number of times each transaction id was granted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lineage {
    pub rewards: BTreeSet<(Uuid, u64)>,
    pub transactions: BTreeMap<String, u32>,
}

/// A durable progress save in a slot.
#[derive(Clone)]
pub struct SavedProgress {
    pub save: ProgressSave,
    /// Newer saves have higher numbers.
    pub generation: u64,
    pub lineage: Lineage,
    /// The view of a save whose write completed but whose commit the process never reported
    /// (killed in between). The slot is restorable all the same, so the shell reports the
    /// commit with this view when it restores from it; until then the journal does not know
    /// the slot and would compact past its mark (J5).
    pub unreported_commit: Option<DurableView>,
}
/// An exact checkpoint and the build that wrote it.
#[derive(Clone)]
pub struct SavedExact {
    pub checkpoint: Checkpoint,
    pub build: usize,
    pub generation: u64,
    pub lineage: Lineage,
}

/// Everything a device keeps when a process dies: the journal file, up to four progress
/// slots and the exact slot.
#[derive(Clone, Default)]
pub struct Storage {
    pub journal: Option<Vec<u8>>,
    pub slots: [Option<SavedProgress>; 4],
    pub exact: Option<SavedExact>,
}

/// The device a process runs on: what outlives it.
#[derive(Clone, Default)]
pub struct Device {
    pub storage: Storage,
    pub store: MockStore,
    /// The installed build (an index into the harness's builds).
    pub build: usize,
    /// Bumped by a reinstall: a new install is a new instance.
    pub install: u64,
    /// Processes started so far.
    pub launches: u64,
    /// The host timeline.
    pub tick: u64,
    /// Wall time spent away, added to the host clock.
    pub away_ms: u64,
}

/// The real driver around the mock provider.
pub struct MockHost {
    host: PlatformHost,
    handle: MockHandle,
    policy: MockPolicy,
    device: Device,
    attach_tick: Option<u64>,
}

/// A frame between `before_step` and the step.
pub struct Prepared {
    pub tick: u64,
    pub host_ms: u64,
    input: InputState,
    base: usize,
}
impl Prepared {
    /// The input the engine will step, driver messages included.
    pub fn input(&self) -> &InputState {
        &self.input
    }
    /// The platform messages the driver appended to the game's own input.
    pub fn injected(&self) -> &[InputMessage] {
        &self.input.messages[self.base..]
    }
}

/// One finished frame.
pub struct Frame {
    pub tick: u64,
    pub host_ms: u64,
    /// The platform messages the driver appended, whether or not the step succeeded.
    pub injected: Vec<InputMessage>,
    /// The step's result; the driver has been told.
    pub step: Result<(), String>,
}

fn entropy(policy: &MockPolicy, device: &Device) -> [u8; 16] {
    if device.launches == 0
        && device.install == 0
        && let Some(instance) = policy.host.instance
    {
        return *instance.as_bytes();
    }
    let mut hasher = Sha256::new();
    hasher.update(b"engine.platform.mock.entropy");
    hasher.update(policy.host.seed.to_be_bytes());
    hasher.update(device.install.to_be_bytes());
    hasher.update(device.launches.to_be_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes
}

impl MockHost {
    /// A new device: empty storage, an empty store, tick 0.
    pub fn new(
        policy: MockPolicy,
        bindings: Bindings,
        channel: Channel,
    ) -> Result<Self, MockError> {
        Self::boot(policy, bindings, channel, Device::default())
    }

    /// Start a process on `device`: a driver built from the persisted journal, a provider
    /// around the device's store.
    pub fn boot(
        policy: MockPolicy,
        bindings: Bindings,
        channel: Channel,
        mut device: Device,
    ) -> Result<Self, MockError> {
        policy.validate()?;
        let cfg = HostConfig {
            mode: HostMode::Mock,
            platform: policy.host.platform,
            channel,
            profile: Profile::Dev,
            budget_messages: 8,
            bindings,
            app: AppInfo {
                app_version: format!("1.0.{}", device.build),
                build: 1 + device.build as u64,
                os: "mock".to_owned(),
                device_class: DeviceClass::Phone,
                locale: "en-US".to_owned(),
                test_mode: true,
            },
            entropy: entropy(&policy, &device),
        };
        let (provider, handle) =
            MockProvider::with_store(policy.clone(), device.store.clone(), device.tick)?;
        handle.reseed(policy.host.seed ^ device.launches.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let host = PlatformHost::new(cfg, device.storage.journal.clone(), Box::new(provider))?;
        device.launches += 1;
        let mock = Self {
            host,
            handle,
            policy,
            device,
            attach_tick: None,
        };
        mock.sync_clock();
        Ok(mock)
    }

    /// The process dies: what is left is the device.
    pub fn into_device(self) -> Device {
        self.device
    }

    pub fn host(&self) -> &PlatformHost {
        &self.host
    }
    pub fn host_mut(&mut self) -> &mut PlatformHost {
        &mut self.host
    }
    pub fn handle(&self) -> &MockHandle {
        &self.handle
    }
    pub fn policy(&self) -> &MockPolicy {
        &self.policy
    }
    pub fn device(&self) -> &Device {
        &self.device
    }
    pub fn device_mut(&mut self) -> &mut Device {
        &mut self.device
    }
    pub fn storage(&self) -> &Storage {
        &self.device.storage
    }
    /// The next frame's tick on the host timeline.
    pub fn tick(&self) -> u64 {
        self.device.tick
    }
    /// The host clock of `tick`: the tick's time plus the time spent away.
    pub fn host_ms(&self, tick: u64) -> u64 {
        host_ms_of_tick(tick) + self.device.away_ms
    }
    /// The mock's wall clock at `tick`.
    pub fn utc_ms(&self, tick: u64) -> u64 {
        self.policy.clock.start_utc_ms + self.host_ms(tick)
    }

    fn sync_clock(&self) {
        let tick = self.device.tick;
        self.handle.set_clock(tick, self.utc_ms(tick));
    }

    fn sample(&self, tick: u64) -> ClockSample {
        ClockSample {
            utc_ms: self.utc_ms(tick),
            utc_offset_min: self.policy.clock.utc_offset_min,
            // The device has been up for 5 s when the timeline starts.
            monotonic_ms: BOOT_UPTIME_MS + self.host_ms(tick),
            boot: Some(Uuid::from_u128(0xb007)),
            trust: self.policy.clock.trust,
        }
    }

    /// Start a fresh scenario on a device with no previous exit or notification.
    pub fn attach_cold(&mut self, engine: &Engine) -> Result<(), MockError> {
        self.attach(
            engine,
            LaunchInfo {
                cold: true,
                from_notification: None,
                previous_exit: engine_platform::wire::PreviousExit::Unknown,
                adopted_cloud: false,
            },
        )
    }

    /// Attach a session to `engine`: the clock and environment facts, then the driver's
    /// attach.
    pub fn attach(&mut self, engine: &Engine, launch: LaunchInfo) -> Result<(), MockError> {
        let tick = self.device.tick;
        self.sync_clock();
        self.host.host_fact(HostFact::Clock(self.sample(tick)));
        self.host.host_fact(HostFact::Environment(HostEnvironment {
            reduce_motion: false,
            text_scale_percent: 100,
            low_power: false,
        }));
        self.host.attach(engine.world(), launch)?;
        self.attach_tick = Some(tick);
        Ok(())
    }

    /// The app leaves for `away_ms` and comes back: the lifecycle facts, a clock sample
    /// from the new wall time and `lifecycle.resumed`. Nothing steps meanwhile.
    ///
    /// A jump that would take the start of the clock, the boot uptime and the total time
    /// away past [`MAX_CLOCK_MS`] is refused before anything happens, the same bound
    /// [`MockPolicy::validate`] puts on the policy's own lifecycle, so the mock's clock never
    /// leaves the port's integer range (EI-439).
    pub fn away(
        &mut self,
        engine: &Engine,
        away_ms: u64,
        opened_notification: Option<String>,
    ) -> Result<(), MockError> {
        let tick = self.device.tick;
        let total = self
            .device
            .away_ms
            .checked_add(away_ms)
            .filter(|total| {
                self.policy
                    .clock
                    .start_utc_ms
                    .checked_add(BOOT_UPTIME_MS)
                    .and_then(|ms| ms.checked_add(*total))
                    .is_some_and(|ms| ms <= MAX_CLOCK_MS)
            })
            .ok_or_else(|| {
                MockError::Clock(format!(
                    "an away jump of {away_ms} ms after {} ms away takes the clock past {MAX_CLOCK_MS}",
                    self.device.away_ms
                ))
            })?;
        self.host
            .host_fact(HostFact::Lifecycle(crate::Lifecycle::Background));
        self.host.suspend(engine.world())?;
        self.host.pump(engine.world(), self.host_ms(tick))?;
        self.device.away_ms = total;
        self.sync_clock();
        self.host
            .host_fact(HostFact::Lifecycle(crate::Lifecycle::Active));
        self.host.host_fact(HostFact::Clock(self.sample(tick)));
        self.host.host_fact(HostFact::Resumed {
            from_notification: opened_notification,
        });
        Ok(())
    }

    /// The policy's clock samples and away jumps due at `tick`.
    fn timeline(&mut self, engine: &Engine, tick: u64) -> Result<(), MockError> {
        let steps: Vec<(u64, Option<String>)> = self
            .policy
            .lifecycle
            .iter()
            .filter(|step| step.at == tick)
            .map(|step| (step.away_ms, step.opened_notification.clone()))
            .collect();
        for (away_ms, notification) in steps {
            self.away(engine, away_ms, notification)?;
        }
        let every = u64::from(self.policy.clock.sample_every_ticks);
        if every > 0 && tick.is_multiple_of(every) && self.attach_tick != Some(tick) {
            self.host.host_fact(HostFact::Clock(self.sample(tick)));
        }
        Ok(())
    }

    /// First half of a frame: the timeline's facts, then `before_step` on `game`'s input.
    pub fn prepare(&mut self, engine: &Engine, game: InputState) -> Result<Prepared, MockError> {
        // The provider polls and answers at the frame's own tick, so a scripted event, an
        // unsolicited purchase, `deliver_at` and every latency land on the tick they name,
        // as the lifecycle steps do (EI-437). The device moves to the next frame only after.
        let tick = self.device.tick;
        self.sync_clock();
        self.timeline(engine, tick)?;
        let host_ms = self.host_ms(tick);
        let base = game.messages.len();
        let mut input = game;
        self.host.before_step(engine.world(), &mut input, host_ms)?;
        self.device.tick += 1;
        Ok(Prepared {
            tick,
            host_ms,
            input,
            base,
        })
    }

    /// Second half: step the engine; `after_step` on success, `step_failed` on `Err`.
    pub fn complete(
        &mut self,
        engine: &mut Engine,
        prepared: Prepared,
    ) -> Result<Frame, MockError> {
        let Prepared {
            tick,
            host_ms,
            input,
            base,
        } = prepared;
        let injected = input.messages[base..].to_vec();
        let step = engine.step(input);
        match &step {
            Ok(()) => self.host.after_step(engine.world(), host_ms)?,
            Err(_) => self.host.step_failed(),
        }
        Ok(Frame {
            tick,
            host_ms,
            injected,
            step,
        })
    }

    /// One frame: frame input, `before_step`, step, `after_step` (or `step_failed`).
    pub fn frame(&mut self, engine: &mut Engine, game: InputState) -> Result<Frame, MockError> {
        let prepared = self.prepare(engine, game)?;
        self.complete(engine, prepared)
    }

    /// Write every journal image the driver offers, then confirm it (atomic and at once).
    /// `true` when a write happened.
    pub fn persist_journal(&mut self) -> bool {
        let mut wrote = false;
        while let Some(write) = self.host.take_journal_write() {
            self.device.storage.journal = Some(write.bytes);
            self.host.journal_persisted(write.version);
            wrote = true;
        }
        wrote
    }

    /// Take the journal image the driver offers and lose it (the process died first).
    pub fn lose_journal_write(&mut self) -> bool {
        let mut lost = false;
        while self.host.take_journal_write().is_some() {
            lost = true;
        }
        lost
    }
}

/// What a [`drive`] run saw.
#[derive(Clone, Debug, Default)]
pub struct DriveReport {
    /// Per frame (the index within this call), the platform messages the driver appended;
    /// PS-5 merges them into `actions` frames to build the resolved tape. Frames that
    /// received none are absent.
    pub injected: Vec<(u64, Vec<InputMessage>)>,
    /// The requests the driver dispatched.
    pub dispatched: Vec<LoggedRequest>,
    /// Effects that reached the provider: `(serial, effect)`.
    pub effects: Vec<(u64, Value)>,
    /// Receipts the world pushed, in order.
    pub receipts_seen: Vec<Value>,
}

/// Sparse post-step observations for scenario evidence. An inbox drained during
/// gameplay still advances its serial. Only changed sections are copied or encoded.
#[derive(Default)]
pub struct BoundaryHistory {
    requests: Requests,
    desired: Desired,
    inbox: Inbox,
}

impl BoundaryHistory {
    pub fn changes(&mut self, engine: &Engine) -> serde_json::Map<String, Value> {
        let mut changes = serde_json::Map::new();
        if let Some(state) = engine.world().resource::<PlatformState>() {
            record_change(
                &mut changes,
                "requests",
                &state.requests,
                &mut self.requests,
            );
            record_change(&mut changes, "desired", &state.desired, &mut self.desired);
            record_change(&mut changes, "inbox", &state.inbox, &mut self.inbox);
        }
        changes
    }
}

fn record_change<T: Clone + PartialEq + serde::Serialize>(
    changes: &mut serde_json::Map<String, Value>,
    name: &str,
    current: &T,
    previous: &mut T,
) {
    if current != previous {
        changes.insert(name.to_owned(), serde_json::json!(current));
        previous.clone_from(current);
    }
}

fn new_receipts(engine: &Engine, report: &mut DriveReport) {
    let Some(state) = engine.world().resource::<PlatformState>() else {
        return;
    };
    for receipt in &state.receipts.ring {
        if receipt.boundary == state.boundary
            && let Ok(value) = serde_json::to_value(receipt)
        {
            report.receipts_seen.push(value);
        }
    }
}

/// Run `ticks` frames of `engine` around `host` in process. `frames[t]` is the game's own
/// input for frame `t` (a shorter slice continues with empty input). Each frame is
/// `before_step`, the step, `after_step`; a journal write is persisted at once. A step
/// `Err` tells the driver (`step_failed`) and ends the run with [`MockError::Step`], as a
/// failed step ends a mobile run.
pub fn drive(
    engine: &mut Engine,
    host: &mut MockHost,
    ticks: u32,
    frames: &[InputState],
) -> Result<DriveReport, MockError> {
    let mut report = DriveReport::default();
    for index in 0..u64::from(ticks) {
        let game = frames.get(index as usize).cloned().unwrap_or_default();
        let frame = host.frame(engine, game)?;
        host.persist_journal();
        if !frame.injected.is_empty() {
            report.injected.push((index, frame.injected.clone()));
        }
        for call in host.handle.take_calls() {
            if let MockCall::Effect(effect) = call
                && let Ok(value) = serde_json::to_value(&effect.effect)
            {
                report.effects.push((effect.serial, value));
            }
        }
        report.dispatched.extend(
            host.host
                .request_log()
                .iter()
                .filter(|logged| logged.host_ms == frame.host_ms)
                .cloned(),
        );
        new_receipts(engine, &mut report);
        if let Err(error) = frame.step {
            return Err(MockError::Step {
                tick: frame.tick,
                error,
            });
        }
    }
    Ok(report)
}
