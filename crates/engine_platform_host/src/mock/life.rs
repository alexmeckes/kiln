//! `DeviceLife`: process kills, rollbacks, app updates, store redeliveries and save cadence
//! on top of the mock, to prove I3 to I6 against a real game factory.
//!
//! A device owns builds (`fn() -> EngineBuilder`, one per installed app version), a scene, a
//! [`MockHost`] and the storage a process leaves behind: the journal file, up to four
//! progress slots and one exact slot. The rules:
//!
//! * A journal write counts only once it is persisted; a kill drops every write the driver
//!   had not been told was persisted.
//! * A save job is reported once, at its commit event: [`DeviceLife`] calls
//!   `committed(&[(slot, &view)])` with the view of the bytes now in each slot written
//!   (`durable_view(world_at_capture)`; for a rotated copy, the view decoded from the
//!   copied bytes), in one call per job. An exact save never calls it. A progress commit
//!   also drops an older exact slot: a host that kept one could restore a world older than
//!   the journal's compaction floor (logged as an engine issue by PS-4b;
//!   `docs/platform-services.md` J5(c) holds a progress slot at the exact slot's mark). A
//!   write that completed but whose commit the process never reported stays restorable
//!   (cw04), and the launch reports every held slot through `restorable_slots`, each view
//!   decoded from the slot's own envelope (`durable_view_of_progress`), so the journal
//!   retains every grant above its mark for a later rollback to that slot (EI-438).
//! * A relaunch builds a new driver from the persisted journal and restores the engine from
//!   the exact slot when the installed build matches and the checkpoint admits, otherwise
//!   from the newest restorable progress slot, otherwise from a fresh world.
//! * [`LifeEvent::StartNew`] relaunches with a fresh world while the progress slots stay
//!   held, and [`LifeEvent::ContinueOlder`] later restores the newest slot from before it.
//!   Between them the fresh world's attach redelivers an unfinished transaction above its
//!   head floor, so the journal has a seq hole under a retained grant of the older slot:
//!   the state EI-425's gap floor exists for (EI-797).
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
use crate::{LaunchInfo, durable_view_of_progress, transaction_id};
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
    /// A progress and an exact write of one capture land in one job; the process dies before
    /// `committed`, so the launch takes the exact path (J5(c), cw18).
    PairSaveKilledBeforeCommit,
    /// A save job in MH-07's shape: the capture goes into the newest slot, the old bytes are
    /// copied into a second slot, and both are reported in one `committed` call.
    RotatePairSave,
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
    /// The host retires a progress slot (the save is deleted) and the exact slot, then
    /// calls `slot_retired`.
    RetireSlot(u8),
    /// A slot is removed while the process is gone (START_NEW, a foreign move): kill, delete
    /// the slot and the exact slot, relaunch. No `slot_retired`: the launch set omits it.
    RetireSlotWhileDown(u8),
    /// App data cleared: journal and saves gone, the store keeps what the player bought.
    Reinstall,
    /// The player starts a new game while the old game's progress slots stay on the device
    /// and restorable (J5(a): every parseable slot is listed): kill, relaunch with a fresh
    /// world. Every held slot stays on disk and in the launch set; the exact slot is dropped
    /// as on any non-exact restore. The generation at this moment is remembered for
    /// `ContinueOlder` (EI-797).
    StartNew,
    /// The player continues the game they had before the last `StartNew`: kill, relaunch
    /// from the newest held slot whose generation is at or below the remembered one (exact
    /// skipped). Does nothing, and does not kill, when no `StartNew` happened or no such
    /// slot is held. A slot that does not prepare falls back to the normal launch order.
    ContinueOlder,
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
    /// Arm counters of the J5 oracles: launches whose set listed a slot the persisted
    /// journal's `slots` map lacked (the EI-435 case).
    pub j5_added: u32,
    /// Launches whose set listed a slot below the mark the persisted map held (stale-high).
    pub j5_lowered: u32,
    /// `RotatePairSave` jobs that reported a copy.
    pub j5_rotate: u32,
    /// Calls where the running world's mark was below every held slot's mark.
    pub j5_world_below: u32,
    /// `StartNew` launches (EI-797).
    pub start_new: u32,
    /// Launches that restored a slot from before the last `StartNew` (`ContinueOlder`).
    pub continue_older: u32,
    /// EI-425 gap floors the driver offered, summed over every process of the case
    /// (`PlatformHost::gap_floors`).
    pub gap_floors: u32,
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
    PairKilledBeforeCommit,
    Rotate,
}
struct PendingSave {
    save: ProgressSave,
    view: DurableView,
    lineage: Lineage,
    mode: SaveMode,
    /// The exact checkpoint of the same capture (`PairKilledBeforeCommit`).
    exact: Option<engine_core::Checkpoint>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pref {
    Normal,
    SkipExact,
    /// A fresh world although progress slots are held (`StartNew`).
    Fresh,
    /// Restore this slot first, exact skipped; if it does not prepare, the normal order
    /// (`ContinueOlder`).
    Slot(u8),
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
    /// Every reward `(instance, seq)` seen in a persisted journal image (J5 oracle).
    rewards_seen: BTreeSet<(Uuid, u64)>,
    j5_added: u32,
    j5_lowered: u32,
    j5_rotate: u32,
    j5_world_below: u32,
    start_new: u32,
    continue_older: u32,
    /// Gap floors of the processes that have ended; the running one is added in `report()`.
    gap_floors: u32,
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
    adopted_cloud: bool,
    /// The generation when the last `StartNew` happened (EI-797).
    start_new_generation: Option<u64>,
}

fn restore_engine(
    builds: &[fn() -> EngineBuilder],
    scene: &Scene,
    seed: u64,
    device: &Device,
    pref: Pref,
) -> (Engine, Restore, Lineage) {
    let build = device.build;
    let fresh = |build: usize| {
        builds[build]()
            .build(scene.clone(), seed & 0xffff_ffff)
            .unwrap_or_else(|error| panic!("the build does not start a fresh world: {error}"))
    };
    if pref == Pref::Fresh {
        return (fresh(build), Restore::Fresh, Lineage::default());
    }
    if let Pref::Slot(slot) = pref
        && let Some(Some(saved)) = device.storage.slots.get(usize::from(slot))
    {
        let builder = builds[build]();
        if let Ok(prepared) = builder.prepare_progress(&saved.save)
            && let Ok(engine) = builder.build_with_resources(
                scene.clone(),
                u64::from(saved.save.seed),
                prepared.resource_seeds,
            )
        {
            return (engine, Restore::Progress(slot), saved.lineage.clone());
        }
    }
    if matches!(pref, Pref::Normal | Pref::Slot(_))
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
    (fresh(build), Restore::Fresh, Lineage::default())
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
            adopted_cloud: false,
            start_new_generation: None,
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
            j5_added: self.obs.j5_added,
            j5_lowered: self.obs.j5_lowered,
            j5_rotate: self.obs.j5_rotate,
            j5_world_below: self.obs.j5_world_below,
            start_new: self.obs.start_new,
            continue_older: self.obs.continue_older,
            gap_floors: self
                .obs
                .gap_floors
                .saturating_add(self.process.as_ref().map_or(0, |p| {
                    u32::try_from(p.host.host().gap_floors()).unwrap_or(u32::MAX)
                })),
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
        });
        device.storage.exact = None;
        // The adopted save may sit below rewards the journal already compacted; J9's gap
        // floor records that skip (cw12), so the J5 oracle starts over from here.
        self.obs.rewards_seen.clear();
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
            self.obs.gap_floors = self.obs.gap_floors.saturating_add(
                u32::try_from(process.host.host().gap_floors()).unwrap_or(u32::MAX),
            );
            self.dead = Some(process.host.into_device());
        }
    }

    fn launch(&mut self, pref: Pref) -> Result<(), MockError> {
        let device = self.dead.take().unwrap_or_default();
        self.record_rewards(&device.storage);
        let first = device.launches == 0;
        let launches_before = device.launches;
        let (engine, restore, lineage) = restore_engine(
            &self.builds,
            &self.scene,
            self.policy.host.seed,
            &device,
            pref,
        );
        self.obs.restores.push(restore);
        if let Pref::Slot(slot) = pref
            && restore == Restore::Progress(slot)
        {
            self.obs.continue_older += 1;
        }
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
        // J5(a): either call may come first. Even launches list the slots before `attach`,
        // odd ones right after it and before the first frame (MobileCore's order).
        if launches_before.is_multiple_of(2) {
            self.report_launch_set(&mut host, &engine);
        }
        host.attach(&engine, launch)?;
        if !launches_before.is_multiple_of(2) {
            self.report_launch_set(&mut host, &engine);
        }
        host.persist_journal();
        self.check_j5(&host, &engine, host.tick(), true);
        self.process = Some(Process { engine, host });
        Ok(())
    }

    /// J5(a): report every progress slot on the device, ascending, each with the view
    /// decoded from the slot's own envelope; a slot the helper cannot decode is left out.
    fn report_launch_set(&mut self, host: &mut MockHost, engine: &Engine) {
        let views: Vec<(u8, DurableView)> = host
            .storage()
            .slots
            .iter()
            .enumerate()
            .filter_map(|(slot, saved)| {
                Some((slot as u8, durable_view_of_progress(&saved.as_ref()?.save)?))
            })
            .collect();
        for (_, view) in &views {
            self.obs
                .committed_finish
                .extend(view.finish_queue.iter().cloned());
        }
        let instance = host.host().instance();
        let persisted = persisted_slots(host.storage());
        for (slot, view) in &views {
            let mark = view.instance_marks.get(&instance).copied().unwrap_or(0);
            match persisted.get(slot) {
                None => self.obs.j5_added += 1,
                Some(held) if mark < *held => self.obs.j5_lowered += 1,
                Some(_) => {}
            }
        }
        self.note_world_below(&views, engine, instance);
        let refs: Vec<(u8, &DurableView)> = views.iter().map(|(slot, v)| (*slot, v)).collect();
        if let Err(error) = host.host_mut().restorable_slots(&refs) {
            self.obs.violate(
                host.tick(),
                "I6",
                format!("restorable_slots refused the launch set: {error}"),
            );
        }
    }

    /// Count a call that ran while the world's mark was below every held slot's mark.
    fn note_world_below(&mut self, views: &[(u8, DurableView)], engine: &Engine, instance: Uuid) {
        if let Some(world) = world_mark(engine, instance)
            && !views.is_empty()
            && views.iter().all(|(_, view)| {
                view.instance_marks
                    .get(&instance)
                    .is_some_and(|mark| world < *mark)
            })
        {
            self.obs.j5_world_below += 1;
        }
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
            LifeEvent::PairSaveKilledBeforeCommit => self.capture(SaveMode::PairKilledBeforeCommit),
            LifeEvent::RotatePairSave => self.capture(SaveMode::Rotate),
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
                    // Real retirements (foreign, START_NEW) move every slot, the exact one too.
                    let device = self.device_mut();
                    device.storage.slots[usize::from(*slot)] = None;
                    device.storage.exact = None;
                    if let Some(process) = &mut self.process {
                        process.host.host_mut().slot_retired(*slot);
                        process.host.persist_journal();
                    }
                }
            }
            LifeEvent::RetireSlotWhileDown(slot) => {
                self.kill();
                if usize::from(*slot) < 4 {
                    let device = self.device_mut();
                    device.storage.slots[usize::from(*slot)] = None;
                    device.storage.exact = None;
                }
                self.launch(Pref::Normal)?;
            }
            LifeEvent::StartNew => {
                self.kill();
                self.start_new_generation = Some(self.generation);
                self.obs.start_new += 1;
                self.launch(Pref::Fresh)?;
            }
            LifeEvent::ContinueOlder => {
                let older = self.start_new_generation.and_then(|limit| {
                    self.device()
                        .storage
                        .slots
                        .iter()
                        .enumerate()
                        .filter_map(|(slot, saved)| Some((slot, saved.as_ref()?.generation)))
                        .filter(|(_, generation)| *generation <= limit)
                        .max_by_key(|(_, generation)| *generation)
                        .map(|(slot, _)| slot as u8)
                });
                if let Some(slot) = older {
                    self.kill_and_relaunch(Pref::Slot(slot))?;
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
        let exact = if mode == SaveMode::PairKilledBeforeCommit {
            let Ok(checkpoint) = process.engine.checkpoint() else {
                return;
            };
            Some(checkpoint)
        } else {
            None
        };
        self.pending = Some(PendingSave {
            save,
            view,
            lineage: self.lineage.clone(),
            mode,
            exact,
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
        let view = self
            .process
            .as_ref()
            .and_then(|p| durable_view(p.engine.world()));
        let saved = SavedExact {
            checkpoint,
            build: self.device().build,
            generation: self.generation,
            lineage: self.lineage.clone(),
            view,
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
        self.record_rewards(host.storage());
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
        self.record_rewards(host.storage());
        if ok {
            self.check_j5(&host, &engine, tick, false);
        }

        // The save that was captured at the start of the tick ends here.
        let mut died = !ok;
        if ok && let Some(pending) = self.pending.take() {
            died = self.finish_save(&mut host, &engine, pending);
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
    fn finish_save(&mut self, host: &mut MockHost, engine: &Engine, pending: PendingSave) -> bool {
        let PendingSave {
            save,
            view,
            lineage,
            mut mode,
            exact,
        } = pending;
        if mode == SaveMode::KilledBeforeWrite {
            return true;
        }
        // A rotation needs a slot to copy; without one it is a plain save.
        let newest = newest_slot(host.storage());
        if mode == SaveMode::Rotate && newest.is_none() {
            mode = SaveMode::Commit;
        }
        self.generation += 1;
        let generation = self.generation;
        let instance = host.host().instance();
        let mut writes: Vec<(u8, DurableView)> = Vec::new();
        {
            let storage = &mut host.device_mut().storage;
            if mode == SaveMode::Rotate {
                let src = newest.unwrap_or(0);
                let copied = storage.slots[src].clone();
                let dst = pick_slot_except(storage, src);
                if let Some(copied) = copied {
                    if let Some(copy_view) = durable_view_of_progress(&copied.save) {
                        writes.push((dst as u8, copy_view));
                        self.obs.j5_rotate += 1;
                    }
                    storage.slots[dst] = Some(copied);
                }
                storage.slots[src] = Some(SavedProgress {
                    save,
                    generation,
                    lineage: lineage.clone(),
                });
                writes.push((src as u8, view.clone()));
            } else {
                let slot = pick_slot(storage);
                storage.slots[slot] = Some(SavedProgress {
                    save,
                    generation,
                    lineage: lineage.clone(),
                });
                writes.push((slot as u8, view.clone()));
            }
            if storage
                .exact
                .as_ref()
                .is_some_and(|exact| exact.generation < generation)
            {
                storage.exact = None;
            }
            if mode == SaveMode::PairKilledBeforeCommit
                && let Some(checkpoint) = exact
            {
                self.generation += 1;
                let build = host.device().build;
                host.device_mut().storage.exact = Some(SavedExact {
                    checkpoint,
                    build,
                    generation: self.generation,
                    lineage,
                    view: Some(view),
                });
            }
        }
        if matches!(
            mode,
            SaveMode::KilledBeforeCommit | SaveMode::PairKilledBeforeCommit
        ) {
            return true;
        }
        for (_, view) in &writes {
            self.obs
                .committed_finish
                .extend(view.finish_queue.iter().cloned());
        }
        self.note_world_below(&writes, engine, instance);
        let refs: Vec<(u8, &DurableView)> = writes.iter().map(|(slot, v)| (*slot, v)).collect();
        if let Err(error) = host.host_mut().committed(&refs) {
            self.obs.violate(
                host.tick(),
                "I6",
                format!("committed refused the job {:?}: {error}", slots_of(&writes)),
            );
        }
        host.persist_journal();
        self.check_j5(host, engine, host.tick(), true);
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
                        if let Some(request) = reward.request
                            && !self.lineage.reward_shows.insert((decoded.session, request))
                        {
                            self.obs.violate(
                                tick,
                                "I5",
                                format!("ad show {request} was granted twice in one timeline"),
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

    /// Remember every reward the persisted journal image holds (J5 oracle).
    fn record_rewards(&mut self, storage: &Storage) {
        if let Some((instance, rewards)) = persisted_rewards(storage) {
            self.obs
                .rewards_seen
                .extend(rewards.into_keys().map(|seq| (instance, seq)));
        }
    }

    /// J5 and J5-live over the persisted journal. Safety (`J5`): every recorded reward of
    /// this instance above the lowest bound (the running world's mark, each held slot's
    /// mark, the exact slot's mark when this build restores it) is still there. Liveness
    /// (`J5-live`, only when `live`): no committed reward at or below the lowest
    /// driver-visible bound is left.
    fn check_j5(&mut self, host: &MockHost, engine: &Engine, tick: u64, live: bool) {
        let storage = host.storage();
        let Some((instance, rewards)) = persisted_rewards(storage) else {
            return;
        };
        let world = world_mark(engine, instance);
        let views: Vec<DurableView> = storage
            .slots
            .iter()
            .flatten()
            .filter_map(|saved| durable_view_of_progress(&saved.save))
            .collect();
        let slot_mark = |view: &DurableView| view.instance_marks.get(&instance).copied();
        let exact_mark = storage
            .exact
            .as_ref()
            .filter(|exact| exact.build == host.device().build)
            .and_then(|exact| slot_mark(exact.view.as_ref()?));
        let bound = world
            .into_iter()
            .chain(views.iter().filter_map(slot_mark))
            .chain(exact_mark)
            .min();
        if let Some(bound) = bound {
            let missing =
                self.obs.rewards_seen.iter().find(|(who, seq)| {
                    *who == instance && *seq > bound && !rewards.contains_key(seq)
                });
            if let Some((_, seq)) = missing {
                self.obs.violate(
                    tick,
                    "J5",
                    format!("reward {instance}/{seq} was compacted above the bound {bound}"),
                );
            }
        }
        if live && !views.is_empty() {
            let live_bound = views
                .iter()
                .map(|view| slot_mark(view).unwrap_or(0))
                .chain(world)
                .min()
                .unwrap_or(0);
            if let Some((seq, _)) = rewards
                .iter()
                .find(|(seq, committed)| **committed && **seq <= live_bound)
            {
                self.obs.violate(
                    tick,
                    "J5-live",
                    format!("committed reward {instance}/{seq} is still held at or below the bound {live_bound}"),
                );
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
    /// final checks. The `drain` press is the stand-in game's: it is pressed only on frames
    /// where the running engine registers that action (EI-844).
    pub fn settle(&mut self) -> Result<(), MockError> {
        self.ensure_running()?;
        let mut settled = false;
        for i in 0..SETTLE_LIMIT {
            let drain = i % 2 == 0
                && self
                    .engine()
                    .is_some_and(|engine| engine.world().has_action("drain"));
            let actions: &[String] = if drain { &["drain".to_owned()] } else { &[] };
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

fn slots_of(writes: &[(u8, DurableView)]) -> Vec<u8> {
    writes.iter().map(|(slot, _)| *slot).collect()
}

/// The held slot with the newest generation.
fn newest_slot(storage: &Storage) -> Option<usize> {
    storage
        .slots
        .iter()
        .enumerate()
        .filter_map(|(slot, saved)| Some((slot, saved.as_ref()?.generation)))
        .max_by_key(|(_, generation)| *generation)
        .map(|(slot, _)| slot)
}

/// `pick_slot` over every slot except `skip`.
fn pick_slot_except(storage: &Storage, skip: usize) -> usize {
    let slots = || {
        storage
            .slots
            .iter()
            .enumerate()
            .filter(|(slot, _)| *slot != skip)
    };
    slots()
        .find(|(_, saved)| saved.is_none())
        .or_else(|| slots().min_by_key(|(_, saved)| saved.as_ref().map_or(0, |s| s.generation)))
        .map_or(0, |(slot, _)| slot)
}

/// This instance's mark in the running world.
fn world_mark(engine: &Engine, instance: Uuid) -> Option<u64> {
    let state = engine.world().resource::<PlatformState>()?;
    state.ledger.hwm.get(&instance.to_string()).map(|m| m.seq)
}

/// The slot marks the persisted journal image holds.
fn persisted_slots(storage: &Storage) -> BTreeMap<u8, u64> {
    let value: Option<Value> = storage
        .journal
        .as_deref()
        .and_then(|bytes| serde_json::from_slice(bytes).ok());
    value
        .and_then(|value| {
            let slots = value.get("slots")?.as_object()?.clone();
            Some(
                slots
                    .into_iter()
                    .filter_map(|(slot, mark)| Some((slot.parse().ok()?, mark.as_u64()?)))
                    .collect(),
            )
        })
        .unwrap_or_default()
}

/// The persisted journal's rewards: `(seq, committed)` of every `ad_reward` entry, and its
/// instance.
fn persisted_rewards(storage: &Storage) -> Option<(Uuid, BTreeMap<u64, bool>)> {
    let value: Value = serde_json::from_slice(storage.journal.as_deref()?).ok()?;
    let instance = value.get("instance")?.as_str()?.parse().ok()?;
    let rewards = value
        .get("entries")?
        .as_array()?
        .iter()
        .filter(|entry| entry.pointer("/body/type").and_then(Value::as_str) == Some("ad_reward"))
        .filter_map(|entry| {
            Some((
                entry.get("seq")?.as_u64()?,
                entry
                    .get("committed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            ))
        })
        .collect();
    Some((instance, rewards))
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
/// the odd reinstall, over `ticks` host ticks, plus the start-new arm of EI-797 in about one
/// seed in five. Events are sorted by tick; ties keep the order they were drawn in, and the
/// arm's events come after the base events of the same tick.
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
        if dice.one_in(1200) {
            events.push(LifeEvent::PairSaveKilledBeforeCommit);
        }
        if dice.one_in(300) {
            events.push(LifeEvent::RotatePairSave);
        }
        if dice.one_in(1500) {
            events.push(LifeEvent::RetireSlotWhileDown((t % 4) as u8));
        }
        out.extend(events.into_iter().map(|event| (t, event)));
    }
    start_new_arm(seed, ticks, &mut out);
    out
}

/// EI-797: in about one seed in five, build the state EI-425 needs. An older slot is saved, a
/// rewarded show and a purchase follow it, the player starts a new game (fresh world, the
/// slot still held; the fresh launch's attach redelivers the unfinished purchase above the
/// floor and leaves a hole), and later continues the older game, whose mark is below the hole
/// with a retained reward between. The draws come from a second `Dice`, after the main loop,
/// so a seed that does not draw the arm keeps its schedule.
fn start_new_arm(seed: u64, ticks: u64, out: &mut Vec<(u64, LifeEvent)>) {
    let mut dice = Dice(RandomStream::seeded(
        seed.wrapping_mul(0xd1b5_4a32_d192_ed03) ^ 0x57a2_7e0e,
    ));
    if ticks < 240 || !dice.one_in(ARM_ONE_IN) {
        return;
    }
    let t0 = 40 + u64::from(dice.below(u32::try_from(ticks - 240).unwrap_or(u32::MAX)));
    out.extend([
        (t0, LifeEvent::ProgressSave),
        (t0 + ARM_ASK, LifeEvent::Press("ask_feast".to_owned())),
        (t0 + ARM_BUY, LifeEvent::Press("buy_pack".to_owned())),
        (t0 + ARM_START_NEW, LifeEvent::StartNew),
        (t0 + ARM_START_NEW + 2, LifeEvent::Redeliver),
        (t0 + ARM_START_NEW + ARM_CONTINUE, LifeEvent::ContinueOlder),
    ]);
    // Stable: base events stay ahead of the arm's on the same tick.
    out.sort_by_key(|(tick, _)| *tick);
}

/// The arm is drawn in one seed in this many.
const ARM_ONE_IN: u32 = 5;
/// Offsets from the arm's first tick (the older slot's save), in host ticks.
const ARM_ASK: u64 = 3;
const ARM_BUY: u64 = 6;
const ARM_START_NEW: u64 = 60;
/// Ticks from `StartNew` to `ContinueOlder`: at least one poll, so the fresh launch's
/// redelivery has re-journalled the purchase.
const ARM_CONTINUE: u64 = 12;
