//! `DeviceLife`: process kills, rollbacks, app updates, store redeliveries and save cadence
//! on top of the mock, to prove I3 to I6 against a real game factory.
//!
//! A device owns builds (`fn() -> EngineBuilder`, one per installed app version), a scene, a
//! [`MockHost`] and the storage a process leaves behind: the journal file, up to four
//! progress slots and one exact slot. The rules:
//!
//! * A journal write counts only once it is persisted; a kill drops every write the driver
//!   had not been told was persisted.
//! * A progress write is a durable progress save only at its commit event; only then does
//!   [`DeviceLife`] call `committed(slot, &durable_view(world_at_capture))`. An exact save
//!   never calls it. A progress commit also drops an older exact slot: a host that kept
//!   one could restore a world older than the journal's compaction floor (logged as an
//!   engine issue by PS-4b; `docs/platform-services.md` J5 is silent on it). A write that
//!   completed but whose commit the process never reported stays restorable (cw04); when a
//!   launch restores from it the commit is reported then, with the view captured with it,
//!   so the journal retains every grant above its mark for a later rollback to that slot.
//! * A relaunch builds a new driver from the persisted journal and restores the engine from
//!   the exact slot when the installed build matches and the checkpoint admits, otherwise
//!   from the newest restorable progress slot, otherwise from a fresh world.
//! * The mock store keeps unfinished transactions across kills and redelivers them at the
//!   next attach (and on [`LifeEvent::Redeliver`]) until finished. An ask-to-buy purchase
//!   (`BuyOutcome::Pending`) is held as an approval, which also survives kills, and becomes
//!   a transaction only at the first poll at or after its approval tick (EI-441).
//!
//! **What it checks** (`LifeReport.violations`): no reward `(instance, seq)` and no
//! transaction is granted twice in one timeline (I5); every request the driver resolves is
//! resolved once, a rewarded `closed` never travels before its reward, and after the final
//! settle no request is pending (I3); a floor never skips a retained journal entry unless
//! the world had no mark; the world catches up with the journal head (no skipped grant); a
//! finish reaches the store only for an id a durable save listed in its `finish_queue` (I6);
//! after the final settle no finish is left undone.
use super::host::{Device, Lineage, SavedExact, SavedProgress, Storage};
use super::{MockError, MockHost, MockPolicy};
use crate::bindings::{Bindings, Channel};
use crate::{LaunchInfo, transaction_id};
use engine_core::progress::ProgressSave;
use engine_core::random::RandomStream;
use engine_core::{Engine, EngineBuilder, InputState};
use engine_model::Scene;
use engine_platform::durable::{DurableView, durable_view};
use engine_platform::state::{PlatformState, RequestState};
use engine_platform::wire::{Decoded, HostMessage, Outcome, PreviousExit, ReceiptCode, TxState};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use uuid::Uuid;

/// The actions the stand-in game binds, and what `seeded_schedule` presses.
pub const GAME_ACTIONS: [&str; 7] = [
    "ask_feast",
    "ask_bonus",
    "buy_pack",
    "buy_remove",
    "restore",
    "drain",
    "fetch_config",
];

/// How many frames the final settle may run before it reports a stall.
const SETTLE_LIMIT: u64 = 2_400;
/// Consecutive quiet frames that end the settle.
const SETTLE_QUIET: u64 = 40;

/// One thing that happens to the device at a tick (`at`, the host timeline).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifeEvent {
    /// The game's own input for the tick: the logical action `name` is held.
    Press(String),
    /// The process dies at the start of the tick and the app relaunches.
    Kill,
    /// The tick runs through `before_step`; the journal write it produced is lost with
    /// the process (an ad reward callback whose journal write did not persist: cw01, cw05).
    KillBeforeJournalPersist,
    /// The journal write persists; the process dies before the step injects anything
    /// (cw02, cw07).
    KillAfterPersistBeforeInject,
    /// A durable progress save: captured now, written and committed at the end of the tick.
    ProgressSave,
    /// The process dies before the progress write is durable.
    ProgressSaveKilledBeforeWrite,
    /// The progress write is durable; the process dies before `committed` (cw04).
    ProgressSaveKilledBeforeCommit,
    /// An exact checkpoint, written at once. It never calls `committed`.
    ExactSave,
    /// Kill, then restore the newest progress slot (the exact slot is not used).
    RollbackCurrent,
    /// Kill, lose the newest progress slot, restore the one before it.
    RollbackPrevious,
    /// The app updates to build `to_build` (an index into the device's builds): the
    /// process restarts and the exact slot is incompatible if the build changed.
    AppUpdate { to_build: usize },
    /// The store reports every unfinished transaction again at the next poll.
    Redeliver,
    /// The app is backgrounded and returns `ms` of wall time later.
    Away { ms: u64 },
    /// The next poll delivers its callbacks in reverse order.
    ReorderCallbacks,
    /// The host retires a progress slot (the save is deleted).
    RetireSlot(u8),
    /// App data cleared: journal and saves gone, the store keeps what the player bought.
    Reinstall,
}

/// Where the engine of a launch came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restore {
    Exact,
    Progress(u8),
    Fresh,
}

/// What a run proved.
#[derive(Clone, Debug, Default)]
pub struct LifeReport {
    /// Admissions of each transaction id across the whole run (a rollback may admit one again).
    pub grants_per_transaction: BTreeMap<String, u32>,
    /// Reward admissions across the whole run.
    pub rewards_granted: u32,
    /// Duplicate admissions the ledger refused (`duplicate` and `already_granted` receipts).
    pub duplicates_prevented: u32,
    /// Store transaction ids finished at the store, in order.
    pub finishes: Vec<String>,
    /// Empty unless an invariant failed.
    pub violations: Vec<String>,
    /// A digest of the final world, the journal, the store and every platform message carried.
    pub final_hash: String,
    /// Rewards in the final timeline.
    pub lineage_rewards: u32,
    pub launches: u32,
    pub ticks: u64,
    pub restores: Vec<Restore>,
}

enum KillPoint {
    None,
    BeforePersist,
    AfterPersist,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveMode {
    Commit,
    KilledBeforeWrite,
    KilledBeforeCommit,
}
struct PendingSave {
    save: ProgressSave,
    view: DurableView,
    lineage: Lineage,
    mode: SaveMode,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pref {
    Normal,
    SkipExact,
}

struct Process {
    engine: Engine,
    host: MockHost,
}

#[derive(Default)]
struct Observer {
    violations: Vec<String>,
    rewards_granted: u32,
    grants_per_transaction: BTreeMap<String, u32>,
    duplicates_prevented: u32,
    /// Transaction ids a committed view listed in its finish queue.
    committed_finish: BTreeSet<String>,
    /// Results carried per `(session, request)`.
    results: BTreeMap<(Uuid, u64), u32>,
    /// `(session, request)` of every reward carried with a request reference.
    reward_requests: BTreeSet<(Uuid, u64)>,
    restores: Vec<Restore>,
    ticks: u64,
    quiet_frames: u64,
    transcript: Sha256,
    /// How many of the running provider's refused events are already reported.
    rejected_reported: usize,
}
impl Observer {
    /// Record a broken invariant. `tag` names it (`I3`, `I5`, `I6`, `liveness`, `step`).
    fn violate(&mut self, tick: u64, tag: &str, message: String) {
        if self.violations.len() < 32 {
            self.violations
                .push(format!("{tag}: tick {tick}: {message}"));
        }
    }
}

/// A platform message a step carried, for tests that read the transcript.
#[derive(Clone, Debug)]
pub struct Carried {
    /// The host tick of the frame.
    pub tick: u64,
    /// The launch (process) number.
    pub launch: u64,
    pub message: Decoded,
}

/// A device around a real game factory.
pub struct DeviceLife {
    builds: Vec<fn() -> EngineBuilder>,
    scene: Scene,
    policy: MockPolicy,
    bindings: Bindings,
    channel: Channel,
    process: Option<Process>,
    dead: Option<Device>,
    generation: u64,
    lineage: Lineage,
    pending: Option<PendingSave>,
    obs: Observer,
    trace: Option<Vec<Carried>>,
    started: bool,
    /// Slots to retire at the next launch (the host deleted them while the process was gone).
    retire_next: Vec<u8>,
    adopted_cloud: bool,
}

fn restore_engine(
    builds: &[fn() -> EngineBuilder],
    scene: &Scene,
    seed: u64,
    device: &Device,
    pref: Pref,
) -> (Engine, Restore, Lineage) {
    let build = device.build;
    if pref == Pref::Normal
        && let Some(exact) = &device.storage.exact
        && exact.build == build
        && let Ok(engine) =
            builds[build]().restore_checkpoint(scene.clone(), exact.checkpoint.clone())
    {
        return (engine, Restore::Exact, exact.lineage.clone());
    }
    let mut candidates: Vec<(usize, &SavedProgress)> = device
        .storage
        .slots
        .iter()
        .enumerate()
        .filter_map(|(slot, saved)| Some((slot, saved.as_ref()?)))
        .collect();
    candidates.sort_by_key(|(_, saved)| std::cmp::Reverse(saved.generation));
    for (slot, saved) in candidates {
        let builder = builds[build]();
        if let Ok(prepared) = builder.prepare_progress(&saved.save)
            && let Ok(engine) = builder.build_with_resources(
                scene.clone(),
                u64::from(saved.save.seed),
                prepared.resource_seeds,
            )
        {
            return (engine, Restore::Progress(slot as u8), saved.lineage.clone());
        }
    }
    let engine = builds[build]()
        .build(scene.clone(), seed & 0xffff_ffff)
        .unwrap_or_else(|error| panic!("the build does not start a fresh world: {error}"));
    (engine, Restore::Fresh, Lineage::default())
}

impl DeviceLife {
    /// A device with `builds` (index 0 installed), a `scene` and a `policy`.
    pub fn new(
        builds: Vec<fn() -> EngineBuilder>,
        scene: Scene,
        policy: MockPolicy,
    ) -> Result<Self, MockError> {
        policy.validate()?;
        if builds.is_empty() {
            return Err(MockError::Policy(
                "a device needs at least one build".to_owned(),
            ));
        }
        Ok(Self {
            builds,
            scene,
            policy,
            bindings: Bindings::default(),
            channel: Channel::Lab,
            process: None,
            dead: Some(Device::default()),
            generation: 0,
            lineage: Lineage::default(),
            pending: None,
            obs: Observer {
                transcript: Sha256::new(),
                ..Observer::default()
            },
            trace: None,
            started: false,
            retire_next: Vec::new(),
            adopted_cloud: false,
        })
    }

    /// Use `bindings` and `channel` instead of the defaults (a mock platform needs none).
    pub fn with_bindings(mut self, bindings: Bindings, channel: Channel) -> Self {
        self.bindings = bindings;
        self.channel = channel;
        self
    }
    /// Keep every platform message a step carries, for [`DeviceLife::trace`].
    pub fn with_trace(mut self) -> Self {
        self.trace = Some(Vec::new());
        self
    }

    /// A seeded fault schedule over `ticks` host ticks, drawn from the engine's
    /// `RandomStream` alone (see [`seeded_schedule`]).
    pub fn seeded_schedule(seed: u64, ticks: u64) -> Vec<(u64, LifeEvent)> {
        seeded_schedule(seed, ticks)
    }

    // ---------------------------------------------------------------- inspection

    pub fn engine(&self) -> Option<&Engine> {
        self.process.as_ref().map(|p| &p.engine)
    }
    pub fn engine_mut(&mut self) -> Option<&mut Engine> {
        self.process.as_mut().map(|p| &mut p.engine)
    }
    pub fn host(&self) -> Option<&MockHost> {
        self.process.as_ref().map(|p| &p.host)
    }
    pub fn host_mut(&mut self) -> Option<&mut MockHost> {
        self.process.as_mut().map(|p| &mut p.host)
    }
    pub fn device(&self) -> &Device {
        match (&self.process, &self.dead) {
            (Some(process), _) => process.host.device(),
            (None, Some(device)) => device,
            (None, None) => unreachable!("a device is either running or dead"),
        }
    }
    fn device_mut(&mut self) -> &mut Device {
        match (&mut self.process, &mut self.dead) {
            (Some(process), _) => process.host.device_mut(),
            (None, Some(device)) => device,
            (None, None) => unreachable!("a device is either running or dead"),
        }
    }
    pub fn storage(&self) -> &Storage {
        &self.device().storage
    }
    pub fn store(&self) -> super::MockStore {
        self.device().store.clone()
    }
    /// The next frame's tick on the host timeline.
    pub fn tick(&self) -> u64 {
        self.device().tick
    }
    /// The platform messages the steps carried (only with [`DeviceLife::with_trace`]).
    pub fn trace(&self) -> &[Carried] {
        self.trace.as_deref().unwrap_or(&[])
    }
    /// The grants of the current timeline.
    pub fn lineage(&self) -> &Lineage {
        &self.lineage
    }
    /// The install instance of the running driver.
    pub fn instance(&self) -> Option<Uuid> {
        self.host().map(|h| h.host().instance())
    }

    // ------------------------------------------------------------------ the run

    /// Run `ticks` frames under `schedule` (events at absolute host ticks), then settle:
    /// the game drains, saves and the driver finishes until nothing is left to do, and the
    /// final checks run.
    pub fn run(
        &mut self,
        schedule: &[(u64, LifeEvent)],
        ticks: u64,
    ) -> Result<LifeReport, MockError> {
        self.advance(schedule, ticks)?;
        self.settle()?;
        Ok(self.report())
    }

    /// Run `ticks` frames under `schedule` and stop where they end.
    pub fn advance(&mut self, schedule: &[(u64, LifeEvent)], ticks: u64) -> Result<(), MockError> {
        self.ensure_running()?;
        let mut by_tick: BTreeMap<u64, Vec<&LifeEvent>> = BTreeMap::new();
        for (at, event) in schedule {
            by_tick.entry(*at).or_default().push(event);
        }
        let end = self.tick() + ticks;
        while self.tick() < end {
            let tick = self.tick();
            let mut actions = Vec::new();
            let mut kill = KillPoint::None;
            for event in by_tick.get(&tick).into_iter().flatten() {
                self.apply(event, &mut actions, &mut kill)?;
            }
            self.frame(&actions, kill)?;
        }
        Ok(())
    }

    /// The final report of what has run so far.
    pub fn report(&mut self) -> LifeReport {
        let store = self.store();
        let mut hasher = self.obs.transcript.clone();
        if let Some(journal) = &self.device().storage.journal {
            hasher.update(journal);
        }
        if let Some(process) = &self.process
            && let Ok(snapshot) = process.engine.snapshot()
        {
            hasher.update(snapshot.state_hash.as_bytes());
        }
        for id in store.unfinished().iter().chain(store.finished().iter()) {
            hasher.update(id.as_bytes());
        }
        let digest = hasher.finalize();
        let final_hash = digest.iter().map(|b| format!("{b:02x}")).collect();
        LifeReport {
            grants_per_transaction: self.obs.grants_per_transaction.clone(),
            rewards_granted: self.obs.rewards_granted,
            duplicates_prevented: self.obs.duplicates_prevented,
            finishes: store.finished(),
            violations: self.obs.violations.clone(),
            final_hash,
            lineage_rewards: u32::try_from(self.lineage.rewards.len()).unwrap_or(u32::MAX),
            launches: u32::try_from(self.device().launches).unwrap_or(u32::MAX),
            ticks: self.obs.ticks,
            restores: self.obs.restores.clone(),
        }
    }

    /// A cloud save from another device arrives and is adopted: the process restarts from it
    /// as the newest save (`LaunchInfo.adopted_cloud`).
    pub fn adopt_cloud(&mut self, save: ProgressSave) -> Result<(), MockError> {
        self.ensure_running()?;
        self.kill();
        self.generation += 1;
        let generation = self.generation;
        let device = self.device_mut();
        let slot = pick_slot(&device.storage);
        device.storage.slots[slot] = Some(SavedProgress {
            save,
            generation,
            lineage: Lineage::default(),
            unreported_commit: None,
        });
        device.storage.exact = None;
        self.adopted_cloud = true;
        self.launch(Pref::Normal)
    }

    fn ensure_running(&mut self) -> Result<(), MockError> {
        if self.process.is_none() {
            self.launch(Pref::Normal)?;
        }
        self.started = true;
        Ok(())
    }

    // ---------------------------------------------------------- launch and kill

    /// The process dies. Unpersisted journal writes, an uncommitted progress write and every
    /// in-memory fact die with it; the device keeps its storage and its store.
    fn kill(&mut self) {
        self.pending = None;
        if let Some(process) = self.process.take() {
            // What the process sent its provider since the last check (an attach's finishes
            // when it dies before its first frame) is checked before it is gone.
            self.check_provider(&process.host, process.host.tick());
            self.dead = Some(process.host.into_device());
        }
    }

    fn launch(&mut self, pref: Pref) -> Result<(), MockError> {
        let device = self.dead.take().unwrap_or_default();
        let first = device.launches == 0;
        let (engine, restore, lineage) = restore_engine(
            &self.builds,
            &self.scene,
            self.policy.host.seed,
            &device,
            pref,
        );
        self.obs.restores.push(restore);
        self.obs.rejected_reported = 0;
        self.lineage = lineage;
        // The new timeline did not start from the exact slot, so the slot belongs to a
        // history this world no longer has: a later restore of it would travel back past
        // everything the journal has since done.
        let mut device = device;
        if restore != Restore::Exact {
            device.storage.exact = None;
        }
        let mut host = MockHost::boot(
            self.policy.clone(),
            self.bindings.clone(),
            self.channel,
            device,
        )?;
        let launch = LaunchInfo {
            cold: true,
            from_notification: None,
            previous_exit: if first {
                PreviousExit::Clean
            } else {
                PreviousExit::Unknown
            },
            adopted_cloud: std::mem::take(&mut self.adopted_cloud),
        };
        host.attach(&engine, launch)?;
        for slot in std::mem::take(&mut self.retire_next) {
            host.host_mut().slot_retired(slot);
        }
        // A save that landed but was never committed is now the world's own history: report
        // its commit, so a later rollback to this slot finds every grant above its mark.
        if let Restore::Progress(slot) = restore
            && let Some(view) = host.device_mut().storage.slots[usize::from(slot)]
                .as_mut()
                .and_then(|saved| saved.unreported_commit.take())
        {
            self.obs
                .committed_finish
                .extend(view.finish_queue.iter().cloned());
            if let Err(error) = host.host_mut().committed(slot, &view) {
                self.obs.violate(
                    host.tick(),
                    "I6",
                    format!("committed refused restored slot {slot}: {error}"),
                );
            }
        }
        host.persist_journal();
        self.process = Some(Process { engine, host });
        Ok(())
    }

    fn kill_and_relaunch(&mut self, pref: Pref) -> Result<(), MockError> {
        self.kill();
        self.launch(pref)
    }

    // ------------------------------------------------------------------- events

    fn apply(
        &mut self,
        event: &LifeEvent,
        actions: &mut Vec<String>,
        kill: &mut KillPoint,
    ) -> Result<(), MockError> {
        match event {
            LifeEvent::Press(name) => actions.push(name.clone()),
            LifeEvent::Kill => self.kill_and_relaunch(Pref::Normal)?,
            LifeEvent::KillBeforeJournalPersist => *kill = KillPoint::BeforePersist,
            LifeEvent::KillAfterPersistBeforeInject => *kill = KillPoint::AfterPersist,
            LifeEvent::ProgressSave => self.capture(SaveMode::Commit),
            LifeEvent::ProgressSaveKilledBeforeWrite => {
                self.capture(SaveMode::KilledBeforeWrite);
            }
            LifeEvent::ProgressSaveKilledBeforeCommit => {
                self.capture(SaveMode::KilledBeforeCommit);
            }
            LifeEvent::ExactSave => self.exact_save()?,
            LifeEvent::RollbackCurrent => self.kill_and_relaunch(Pref::SkipExact)?,
            LifeEvent::RollbackPrevious => {
                // The newest save is unreadable: the host drops it and the previous one restores.
                self.kill();
                let device = self.device_mut();
                let newest = device
                    .storage
                    .slots
                    .iter()
                    .enumerate()
                    .filter_map(|(slot, saved)| Some((slot, saved.as_ref()?.generation)))
                    .max_by_key(|(_, generation)| *generation)
                    .map(|(slot, _)| slot);
                if let Some(slot) = newest {
                    device.storage.slots[slot] = None;
                    self.retire_next.push(slot as u8);
                }
                self.launch(Pref::SkipExact)?;
            }
            LifeEvent::AppUpdate { to_build } => {
                self.kill();
                let last = self.builds.len() - 1;
                self.device_mut().build = (*to_build).min(last);
                self.launch(Pref::Normal)?;
            }
            LifeEvent::Redeliver => {
                if let Some(process) = &self.process {
                    process.host.handle().redeliver();
                }
            }
            LifeEvent::Away { ms } => {
                if let Some(process) = &mut self.process {
                    process.host.away(&process.engine, *ms, None)?;
                }
            }
            LifeEvent::ReorderCallbacks => {
                if let Some(process) = &self.process {
                    process.host.handle().reorder_next_poll();
                }
            }
            LifeEvent::RetireSlot(slot) => {
                if usize::from(*slot) < 4 {
                    self.device_mut().storage.slots[usize::from(*slot)] = None;
                    if let Some(process) = &mut self.process {
                        process.host.host_mut().slot_retired(*slot);
                        process.host.persist_journal();
                    }
                }
            }
            LifeEvent::Reinstall => {
                self.kill();
                let device = self.device_mut();
                device.storage = Storage::default();
                device.install += 1;
                self.launch(Pref::Normal)?;
            }
        }
        Ok(())
    }

    /// Capture a durable progress save from the running world, to be written at the end of
    /// the tick.
    fn capture(&mut self, mode: SaveMode) {
        let Some(process) = &self.process else {
            return;
        };
        let Ok(save) = process.engine.capture_progress("life") else {
            return;
        };
        let Some(view) = durable_view(process.engine.world()) else {
            return;
        };
        self.pending = Some(PendingSave {
            save,
            view,
            lineage: self.lineage.clone(),
            mode,
        });
    }

    fn exact_save(&mut self) -> Result<(), MockError> {
        let Some(process) = &self.process else {
            return Ok(());
        };
        let Ok(checkpoint) = process.engine.checkpoint() else {
            return Ok(());
        };
        self.generation += 1;
        let saved = SavedExact {
            checkpoint,
            build: self.device().build,
            generation: self.generation,
            lineage: self.lineage.clone(),
        };
        self.device_mut().storage.exact = Some(saved);
        Ok(())
    }

    // -------------------------------------------------------------------- frame

    fn frame(&mut self, actions: &[String], kill: KillPoint) -> Result<(), MockError> {
        self.ensure_running()?;
        let Some(Process {
            mut engine,
            mut host,
        }) = self.process.take()
        else {
            return Ok(());
        };
        let game = InputState {
            actions: actions.iter().map(|name| (name.clone(), 1.0)).collect(),
            messages: Vec::new(),
        };
        let boom = actions.iter().any(|name| name == "boom");
        let instance = host.host().instance();
        let prepared = host.prepare(&engine, game)?;
        let tick = prepared.tick;
        self.obs.ticks += 1;

        let lane: Vec<Decoded> = prepared
            .injected()
            .iter()
            .filter_map(|message| engine_platform::wire::decode(message).ok())
            .collect();
        let pre = Pre::read(&engine, instance, &lane);
        // The calls of the attach and of `before_step` are checked before a kill can end the
        // frame: a finish issued there must follow a durable save too (I6).
        self.check_provider(&host, tick);

        if matches!(kill, KillPoint::BeforePersist) {
            host.lose_journal_write();
            self.process = Some(Process { engine, host });
            return self.kill_and_relaunch(Pref::Normal);
        }
        host.persist_journal();
        if matches!(kill, KillPoint::AfterPersist) {
            self.process = Some(Process { engine, host });
            return self.kill_and_relaunch(Pref::Normal);
        }

        let launch = host.device().launches;
        let calls_before = host.handle().calls().len();
        let frame = host.complete(&mut engine, prepared)?;
        self.obs
            .transcript
            .update(format!("t{tick}:{}", frame.step.is_ok()).as_bytes());
        for message in &frame.injected {
            self.obs
                .transcript
                .update(serde_json::to_vec(&message.payload).unwrap_or_default());
        }
        let ok = frame.step.is_ok();
        if ok {
            self.obs.quiet_frames = if frame.injected.is_empty() {
                self.obs.quiet_frames + 1
            } else {
                0
            };
            self.observe(&engine, &host, &pre, tick);
            if let Some(trace) = &mut self.trace {
                for message in &lane {
                    trace.push(Carried {
                        tick,
                        launch,
                        message: message.clone(),
                    });
                }
            }
        } else {
            self.obs.quiet_frames = 0;
            if !boom {
                let error = frame.step.clone().err().unwrap_or_default();
                self.obs
                    .violate(tick, "step", format!("a step failed: {error}"));
            }
            // J8: a failed step dispatches nothing.
            if host.handle().calls().len() > calls_before {
                self.obs.violate(
                    tick,
                    "J8",
                    "the provider was called around a step that failed".to_owned(),
                );
            }
        }
        host.persist_journal();

        // The save that was captured at the start of the tick ends here.
        let mut died = !ok;
        if ok && let Some(pending) = self.pending.take() {
            died = self.finish_save(&mut host, pending);
        }
        self.check_provider(&host, tick);
        if died {
            self.process = Some(Process { engine, host });
            return self.kill_and_relaunch(Pref::Normal);
        }
        self.process = Some(Process { engine, host });
        Ok(())
    }

    /// Write and commit a captured progress save. `true` when the process dies in it.
    fn finish_save(&mut self, host: &mut MockHost, pending: PendingSave) -> bool {
        let PendingSave {
            save,
            view,
            lineage,
            mode,
        } = pending;
        if mode == SaveMode::KilledBeforeWrite {
            return true;
        }
        self.generation += 1;
        let generation = self.generation;
        let storage = &mut host.device_mut().storage;
        let slot = pick_slot(storage);
        let committing = mode == SaveMode::Commit;
        storage.slots[slot] = Some(SavedProgress {
            save,
            generation,
            lineage,
            unreported_commit: (!committing).then(|| view.clone()),
        });
        if storage
            .exact
            .as_ref()
            .is_some_and(|exact| exact.generation < generation)
        {
            storage.exact = None;
        }
        if !committing {
            return true;
        }
        self.obs
            .committed_finish
            .extend(view.finish_queue.iter().cloned());
        if let Err(error) = host.host_mut().committed(slot as u8, &view) {
            self.obs.violate(
                host.tick(),
                "I6",
                format!("committed refused slot {slot}: {error}"),
            );
        }
        host.persist_journal();
        false
    }

    // ------------------------------------------------------------- observation

    /// I3, I5 and the floor rule over a step that succeeded.
    fn observe(&mut self, engine: &Engine, host: &MockHost, pre: &Pre, tick: u64) {
        let Some(state) = engine.world().resource::<PlatformState>() else {
            return;
        };
        let instance = pre.instance;
        let mark_after = state
            .ledger
            .hwm
            .get(&instance.to_string())
            .map_or(0, |mark| mark.seq);
        let mut hwm = pre.mark.unwrap_or(0);
        let mut in_lane = BTreeSet::new();
        for decoded in &pre.lane {
            match &decoded.message {
                HostMessage::JournalFloor(floor) if floor.instance == instance => {
                    if pre.mark.is_some()
                        && let Some(seq) = retained_seq_in(host, hwm, floor.seq)
                    {
                        self.obs.violate(
                            tick,
                            "I5",
                            format!(
                                "journal.floor {} skips the retained grant seq {seq} (world mark {hwm})",
                                floor.seq
                            ),
                        );
                    }
                    hwm = hwm.max(floor.seq);
                }
                HostMessage::AdsReward(reward) => {
                    if let Some(request) = reward.request {
                        self.obs.reward_requests.insert((decoded.session, request));
                    }
                    if let Some(seq) = decoded.seq
                        && seq == hwm + 1
                        && seq <= mark_after
                    {
                        hwm = seq;
                        self.obs.rewards_granted += 1;
                        if !self.lineage.rewards.insert((instance, seq)) {
                            self.obs.violate(
                                tick,
                                "I5",
                                format!(
                                    "reward {instance}/{seq} was granted twice in one timeline"
                                ),
                            );
                        }
                    }
                }
                HostMessage::PurchasesTransaction(transaction) => {
                    let id = transaction.transaction.id.clone();
                    if let Some(seq) = decoded.seq
                        && seq == hwm + 1
                        && seq <= mark_after
                    {
                        hwm = seq;
                    }
                    let first = in_lane.insert(id.clone());
                    let before = pre.tx_before.get(&id).copied().flatten();
                    let after = state.ledger.transactions.get(&id).map(|tx| tx.state);
                    if first
                        && matches!(before, None | Some(TxState::Withheld | TxState::Unknown))
                        && after == Some(TxState::Granted)
                    {
                        *self
                            .obs
                            .grants_per_transaction
                            .entry(id.clone())
                            .or_default() += 1;
                        let count = self.lineage.transactions.entry(id.clone()).or_default();
                        *count += 1;
                        if *count > 1 {
                            let message =
                                format!("transaction {id} was granted twice in one timeline");
                            self.obs.violate(tick, "I5", message);
                        }
                    }
                }
                HostMessage::RequestResult { request, outcome } => {
                    let key = (decoded.session, *request);
                    let count = {
                        let count = self.obs.results.entry(key).or_default();
                        *count += 1;
                        *count
                    };
                    if count > 1 {
                        self.obs.violate(
                            tick,
                            "I3",
                            format!("request {request} resolved {count} times"),
                        );
                    }
                    if matches!(outcome, Outcome::Closed { rewarded: true })
                        && !self.obs.reward_requests.contains(&key)
                    {
                        self.obs.violate(
                            tick,
                            "I3",
                            format!("closed{{rewarded}} for request {request} travelled before its reward"),
                        );
                    }
                }
                _ => {}
            }
        }
        for receipt in &state.receipts.ring {
            if receipt.boundary == state.boundary
                && matches!(
                    receipt.code,
                    ReceiptCode::Duplicate | ReceiptCode::AlreadyGranted
                )
            {
                self.obs.duplicates_prevented += 1;
            }
        }
    }

    /// The provider's side of the oracles, over the calls since the last check, which it
    /// then forgets: no event the mock built was refused by the port, and I6.
    fn check_provider(&mut self, host: &MockHost, tick: u64) {
        let rejected = host.handle().rejected();
        if let Some(first) = rejected.get(self.obs.rejected_reported) {
            self.obs.violate(
                tick,
                "mock",
                format!("the mock built an event the port refuses: {first}"),
            );
        }
        self.obs.rejected_reported = rejected.len();
        self.check_finishes(host, tick);
        host.handle().take_calls();
    }

    /// I6: every finish the driver sent to the store follows a durable save that listed it.
    fn check_finishes(&mut self, host: &MockHost, tick: u64) {
        for call in host.handle().calls() {
            if let super::MockCall::Finish(finish) = call {
                let id = transaction_id(&finish.store_transaction_id);
                if !self.obs.committed_finish.contains(&id) {
                    self.obs.violate(
                        tick,
                        "I6",
                        format!(
                            "finish of {} (transaction {id}) before a durable save listed it",
                            finish.store_transaction_id
                        ),
                    );
                }
            }
        }
    }

    // ------------------------------------------------------------------ settle

    /// Stop the faults and let the game and the driver finish: drain the inbox, save so the
    /// driver can finish what was granted, and wait until nothing is left to do. Then run the
    /// final checks.
    pub fn settle(&mut self) -> Result<(), MockError> {
        self.ensure_running()?;
        let mut settled = false;
        for i in 0..SETTLE_LIMIT {
            let actions: &[String] = if i % 2 == 0 {
                &["drain".to_owned()]
            } else {
                &[]
            };
            if i % 24 == 6 {
                self.capture(SaveMode::Commit);
            }
            self.frame(actions, KillPoint::None)?;
            if i > 12 && self.quiet() {
                if self.obs.quiet_frames >= SETTLE_QUIET {
                    settled = true;
                    break;
                }
            } else if !self.quiet() {
                self.obs.quiet_frames = 0;
            }
        }
        let tick = self.tick();
        let problems = self.unsettled();
        if !settled && problems.is_empty() {
            self.obs.violate(
                tick,
                "liveness",
                format!("the device never went quiet in {SETTLE_LIMIT} frames"),
            );
        }
        for (tag, problem) in problems {
            self.obs.violate(tick, tag, problem);
        }
        Ok(())
    }

    fn quiet(&self) -> bool {
        self.unsettled().is_empty()
    }

    /// What is still outstanding, by the invariant it breaks: empty when the device is at
    /// rest.
    fn unsettled(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        let Some(process) = &self.process else {
            return vec![("liveness", "no process".to_owned())];
        };
        let world = process.engine.world();
        let Some(state) = world.resource::<PlatformState>() else {
            return out;
        };
        if let Some(session) = &state.session {
            let pending: Vec<u64> = state
                .requests
                .records
                .values()
                .filter(|r| r.session == session.session && r.state == RequestState::Pending)
                .map(|r| r.id)
                .collect();
            if !pending.is_empty() {
                out.push(("I3", format!("requests {pending:?} never resolved")));
            }
        }
        if let Some(head) = journal_head(process.host.storage()) {
            let instance = process.host.host().instance();
            let mark = state
                .ledger
                .hwm
                .get(&instance.to_string())
                .map_or(0, |mark| mark.seq);
            if mark < head {
                out.push((
                    "I5",
                    format!(
                        "the world's mark {mark} is behind the journal head {head}: a grant was skipped or is stuck"
                    ),
                ));
            }
        }
        if !state.ledger.finish_queue.is_empty() {
            out.push((
                "I6",
                format!(
                    "the finish queue still holds {:?}",
                    state.ledger.finish_queue
                ),
            ));
        }
        let unfinished = self.store().unfinished();
        if !unfinished.is_empty() {
            out.push((
                "I6",
                format!("the store still holds unfinished {unfinished:?}"),
            ));
        }
        if !state.inbox.items.is_empty() {
            out.push(("liveness", "the inbox is not drained".to_owned()));
        }
        if process.host.handle().undelivered() > 0 {
            out.push(("liveness", "provider events are still due".to_owned()));
        }
        if !self.store().approvals().is_empty() {
            out.push((
                "liveness",
                "an ask-to-buy purchase is still waiting for approval".to_owned(),
            ));
        }
        out
    }
}

fn pick_slot(storage: &Storage) -> usize {
    storage
        .slots
        .iter()
        .position(Option::is_none)
        .or_else(|| {
            storage
                .slots
                .iter()
                .enumerate()
                .min_by_key(|(_, saved)| saved.as_ref().map_or(0, |s| s.generation))
                .map(|(slot, _)| slot)
        })
        .unwrap_or(0)
}

/// What a lane's grants are compared with: read before the step.
struct Pre {
    instance: Uuid,
    mark: Option<u64>,
    lane: Vec<Decoded>,
    tx_before: BTreeMap<String, Option<TxState>>,
}
impl Pre {
    fn read(engine: &Engine, instance: Uuid, lane: &[Decoded]) -> Pre {
        let state = engine.world().resource::<PlatformState>();
        let mark = state.and_then(|s| s.ledger.hwm.get(&instance.to_string()).map(|m| m.seq));
        let mut tx_before = BTreeMap::new();
        for decoded in lane {
            if let HostMessage::PurchasesTransaction(t) = &decoded.message {
                let id = t.transaction.id.clone();
                let tx_state = state.and_then(|s| s.ledger.transactions.get(&id).map(|r| r.state));
                tx_before.entry(id).or_insert(tx_state);
            }
        }
        Pre {
            instance,
            mark,
            lane: lane.to_vec(),
            tx_before,
        }
    }
}

/// The persisted journal's `next_seq - 1`: the newest seq it has handed out.
fn journal_head(storage: &Storage) -> Option<u64> {
    let value: Value = serde_json::from_slice(storage.journal.as_deref()?).ok()?;
    value.get("next_seq")?.as_u64()?.checked_sub(1)
}

/// A retained journal entry with a seq in `(above, up_to]`, if any.
fn retained_seq_in(host: &MockHost, above: u64, up_to: u64) -> Option<u64> {
    let value: Value = serde_json::from_slice(host.storage().journal.as_deref()?).ok()?;
    value
        .get("entries")?
        .as_array()?
        .iter()
        .filter_map(|entry| entry.get("seq")?.as_u64())
        .find(|seq| *seq > above && *seq <= up_to)
}

struct Dice(RandomStream);
impl Dice {
    fn below(&mut self, n: u32) -> u32 {
        NonZeroU32::new(n).map_or(0, |n| self.0.below(n))
    }
    fn one_in(&mut self, n: u32) -> bool {
        self.below(n) == 0
    }
}

/// A seeded fault schedule from the engine's `RandomStream` and nothing else: the game's
/// presses (asks, purchases, drains), saves, kills at every journal window, rollbacks, app
/// updates, redeliveries, time away, out-of-order callbacks, step faults, retired slots and
/// the odd reinstall, over `ticks` host ticks. Events are sorted by tick; ties keep the
/// order they were drawn in.
pub fn seeded_schedule(seed: u64, ticks: u64) -> Vec<(u64, LifeEvent)> {
    let mut dice = Dice(RandomStream::seeded(
        seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5c4e_d01e,
    ));
    // Some cases hold back the drain for a long stretch so the inbox fills.
    let drain_every = [12, 40, 150, 100_000][(seed % 4) as usize];
    // Weighted: asks and packs most often.
    const PRESSES: [usize; 12] = [0, 0, 0, 1, 1, 2, 2, 2, 3, 4, 6, 6];
    let mut out: Vec<(u64, LifeEvent)> = Vec::new();
    for t in 1..ticks {
        let mut events = Vec::new();
        if dice.one_in(10) {
            let pick = PRESSES[dice.below(PRESSES.len() as u32) as usize];
            events.push(LifeEvent::Press(GAME_ACTIONS[pick].to_owned()));
        }
        if dice.one_in(drain_every)
            || (drain_every == 100_000 && t > ticks * 3 / 4 && dice.one_in(25))
        {
            events.push(LifeEvent::Press("drain".to_owned()));
        }
        if dice.one_in(90) {
            events.push(LifeEvent::ProgressSave);
        }
        if dice.one_in(1200) {
            events.push(LifeEvent::ProgressSaveKilledBeforeWrite);
        }
        if dice.one_in(1200) {
            events.push(LifeEvent::ProgressSaveKilledBeforeCommit);
        }
        if dice.one_in(160) {
            events.push(LifeEvent::ExactSave);
        }
        if dice.one_in(110) {
            events.push(LifeEvent::Kill);
        }
        if dice.one_in(260) {
            events.push(LifeEvent::KillBeforeJournalPersist);
        }
        if dice.one_in(260) {
            events.push(LifeEvent::KillAfterPersistBeforeInject);
        }
        if dice.one_in(400) {
            events.push(LifeEvent::RollbackCurrent);
        }
        if dice.one_in(500) {
            events.push(LifeEvent::RollbackPrevious);
        }
        if dice.one_in(900) {
            events.push(LifeEvent::AppUpdate {
                to_build: usize::from(t % 2 == 0),
            });
        }
        if dice.one_in(160) {
            events.push(LifeEvent::Redeliver);
        }
        if dice.one_in(500) {
            events.push(LifeEvent::Away {
                ms: [30_000, 3_600_000, 90_000_000][(t % 3) as usize],
            });
        }
        if dice.one_in(120) {
            events.push(LifeEvent::ReorderCallbacks);
        }
        if dice.one_in(900) {
            events.push(LifeEvent::Press("boom".to_owned()));
        }
        if dice.one_in(1500) {
            events.push(LifeEvent::RetireSlot((t % 4) as u8));
        }
        if dice.one_in(4000) {
            events.push(LifeEvent::Reinstall);
        }
        out.extend(events.into_iter().map(|event| (t, event)));
    }
    out
}
