//! Durable progress of the native desktop player: the launch restore and `host.save_progress`
//! (`docs/guides/native-player.md`, "Durable progress").
//!
//! One rule protects the record on disk: a run replaces freely only the `auto` record it
//! started from or wrote itself. Any other one (rejected at launch, skipped by a fresh start,
//! newer than an exact save that was loaded, written by another process) is put aside before
//! it is replaced. A game without a `ProgressContract` reads and writes nothing here.
//!
//! A record can also break the game that restores it. A panic while it is admitted is a
//! rejected slot, and an interactive launch marks the record until its first ticks ran, so
//! that one which ends the game there twice in a row is not tried a third time.
use super::{
    Options, PlayerRuntime, data_dir,
    progress_slots::{AUTO, PREVIOUS, Revision, progress_item, progress_slot_id, read_progress},
};
use crate::{
    Result, SaveStore, VerifiedPackage,
    storage::{KeptRecord, ProgressGuard, ProgressWrite, UNRESTORABLE, kept_name},
};
use engine_runtime::progress::{self, ProgressPreparation, ProgressSave};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
};

/// Kept records the report names; `kept` counts all of them.
const REPORTED_KEPT: usize = 8;
/// Host steps before a write that failed is tried again: five seconds.
const RETRY_STEPS: u64 = 300;
/// Host steps after which a launch counts as good, and how many bad launches in a row make
/// the next one skip the record.
const TRIAL_STEPS: u64 = 120;
const MAX_BAD_LAUNCHES: u32 = 2;
/// This many writes in a row less than a second apart are reported, once.
const FREQUENT_WRITES: u32 = 10;
const FREQUENT_STEPS: u64 = 60;

/// What a launch does with the progress slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    /// Restore at launch, and save on request.
    Restore,
    /// Start fresh whatever the slots hold, and save on request.
    Fresh,
    /// Touch neither slot: co-op, and scripted runs without an explicit save directory.
    Detached,
}
impl Access {
    /// A scripted run is a proof: it restores only when a flag asks, and never reaches the
    /// player's own save directory.
    fn of(options: &Options) -> Self {
        let scripted = options.script.is_some();
        if options.coop.is_some()
            || options.udp_coop.is_some()
            || (scripted && options.data_dir.is_none())
        {
            Self::Detached
        } else if options.fresh_progress || (scripted && !options.restore_progress) {
            Self::Fresh
        } else {
            Self::Restore
        }
    }
}

/// The report's `progress` block.
#[derive(Debug, Default, Serialize)]
struct Report {
    game_id: String,
    /// `restored`, `empty` (no record), `rejected` (records, none restorable) or
    /// `not_requested`.
    start: &'static str,
    restored_from: Option<&'static str>,
    preparation_hash: Option<String>,
    source_schema_version: Option<u32>,
    target_schema_version: Option<u32>,
    seed: u64,
    fallbacks: Vec<Fallback>,
    /// Startup left another record in the world than the one restored.
    changed_at_startup: bool,
    /// Whether this run writes the slots.
    stores: bool,
    requests: u64,
    writes: u64,
    unchanged: u64,
    /// Captured but not stored, because the run touches no slots.
    not_stored: u64,
    /// Attempts the save directory refused; each is repeated.
    failed_attempts: u64,
    /// The game saved a changed record every few ticks.
    too_frequent: bool,
    /// The last request was still not saved when the run ended.
    waiting: bool,
    kept: u64,
    kept_files: Vec<String>,
}
#[derive(Debug, Serialize)]
struct Fallback {
    slot: &'static str,
    reason: String,
}

/// A requested save that has not happened yet.
struct Pending {
    label: String,
    /// Attempts the save directory refused, and the step of the next one.
    failures: u32,
    due: u64,
}

/// The restored record of an interactive launch, until its first ticks ran.
struct Trial {
    revision: String,
    started: Option<u64>,
}

enum SaveError {
    /// The runtime cannot capture a record; trying again changes nothing.
    Refused(String),
    /// The save directory failed; its cause may pass.
    Storage(String),
}

pub(crate) struct DesktopProgress {
    /// `None`: the game registers no contract.
    game_id: Option<String>,
    app_id: String,
    access: Access,
    /// The `auto` revision this run started from or wrote.
    own: Option<String>,
    /// Why an `auto` this run does not own, but could restore, is put aside.
    stranger: &'static str,
    /// Revisions the launch learned not to replace unseen although they may still pass
    /// `progress::prepare`, with the reason.
    held: BTreeMap<String, &'static str>,
    /// The record a fresh entry of this run starts with, for a scene hot reload.
    record: Option<ProgressSave>,
    pending: Option<Pending>,
    /// Host steps of this run, whatever the simulation tick is after a load.
    steps: u64,
    /// The step of the last write, and how many followed each other closely.
    last_write: Option<(u64, u32)>,
    /// Which release the launch marks below are about.
    build: String,
    marks: BTreeMap<String, u32>,
    trial: Option<Trial>,
    ended: bool,
    report: Report,
}

impl DesktopProgress {
    /// Read the slots and restore the first record this build admits, or keep `fresh`.
    /// `admit` runs the launch checks on a restored candidate.
    pub(super) fn launch(
        package: &VerifiedPackage,
        fresh: PlayerRuntime,
        options: &Options,
        admit: &dyn Fn(&mut PlayerRuntime) -> Result<()>,
    ) -> Result<(PlayerRuntime, Self)> {
        let app_id = package.config.app_id.clone();
        let game_id = fresh
            .engine()
            .progress_catalog()
            .and_then(|catalog| catalog["game_id"].as_str().map(str::to_owned));
        let access = Access::of(options);
        let mut this = Self::new(app_id, game_id, access);
        this.report.seed = fresh.engine().seed();
        let Some(game_id) = this.game_id.clone().filter(|_| access != Access::Detached) else {
            return match &options.restore_kept {
                Some(name) => Err(format!(
                    "--restore-kept {name}: this game has not registered durable progress"
                )),
                None => Ok((fresh, this)),
            };
        };
        let root = match &options.data_dir {
            Some(root) => root.clone(),
            None => data_dir(&this.app_id)?,
        };
        let store = SaveStore::open(&root, &this.app_id)?;
        let reads = [AUTO, PREVIOUS].map(|slot| {
            let id = progress_slot_id(&this.app_id, &game_id, slot);
            let read = read_progress(&store, &id);
            if matches!(read.revision, Some(Revision::Unknown)) {
                // A damaged file left in its slot would fail every other save of the store.
                match store.put_aside_unreadable(&id) {
                    Ok(kept) => this.note_kept(kept),
                    Err(error) => {
                        eprintln!(
                            "Progress: the {slot} slot stays in place: {}",
                            plain(&error)
                        )
                    }
                }
            }
            (slot, read)
        });
        if let Some(name) = &options.restore_kept {
            let restored = store
                .kept_progress(name)
                .and_then(|json| ProgressSave::from_json(&json).map_err(|e| e.to_string()))
                .and_then(|save| candidate(package, save, admit))
                .map_err(|error| format!("--restore-kept {name}: {}", plain(&error)))?;
            eprintln!("Progress: restored the kept record {name}; the first tick saves it");
            this.stranger = "replaced";
            // Saved like a request of the game, so the present `auto` is put aside in turn.
            this.pending = Some(Pending::new(restored.save.label.clone()));
            return Ok((this.restored("kept", restored), this));
        }
        if access == Access::Fresh {
            this.stranger = "fresh-start";
            return Ok((fresh, this));
        }
        // A scripted run must not depend on how another run ended.
        let interactive = options.script.is_none();
        if interactive {
            this.build =
                engine_core::canonical_hash(&(&package.config, fresh.engine().progress_catalog()))?;
            this.marks = store.launch_marks(&this.build);
        }
        this.report.start = "empty";
        let mut restored = None;
        let mut present = Vec::new();
        for (slot, read) in reads {
            let revision = match read.revision {
                Some(Revision::Known(revision)) => revision,
                _ => None,
            };
            present.extend(revision.clone());
            if this.report.start == "restored" {
                continue;
            }
            let bad_launches = revision
                .as_ref()
                .and_then(|revision| this.marks.get(revision))
                .copied()
                .unwrap_or(0);
            let outcome = match (read.save, read.error) {
                (Some(_), _) if bad_launches >= MAX_BAD_LAUNCHES && !options.restore_progress => {
                    Err(format!(
                        "the last {bad_launches} launches with it ended in their first ticks; \
                         --restore-progress tries it again"
                    ))
                }
                (Some((_, save)), _) => candidate(package, save, admit),
                (None, Some(error)) => Err(error),
                (None, None) => continue,
            };
            match outcome {
                Ok(found) => {
                    eprintln!("Progress: restored from the {slot} slot");
                    restored = Some(this.restored(slot, found));
                    if let Some(revision) = revision {
                        if this.report.changed_at_startup {
                            this.held.insert(revision.clone(), "startup");
                        } else if slot == AUTO {
                            this.own = Some(revision.clone());
                        }
                        this.trial = interactive.then_some(Trial {
                            revision,
                            started: None,
                        });
                    }
                }
                Err(error) => {
                    let reason = plain(&error);
                    eprintln!("Progress: the {slot} slot was not restored: {reason}");
                    this.report.start = "rejected";
                    this.report.fallbacks.push(Fallback { slot, reason });
                    if let Some(revision) = revision {
                        this.held.insert(revision, UNRESTORABLE);
                    }
                }
            }
        }
        this.marks.retain(|revision, _| present.contains(revision));
        if this.report.start == "rejected" {
            eprintln!("Progress: no slot could be restored; starting fresh");
        }
        Ok((restored.unwrap_or(fresh), this))
    }

    fn new(app_id: String, game_id: Option<String>, access: Access) -> Self {
        Self {
            report: Report {
                game_id: game_id.clone().unwrap_or_default(),
                start: "not_requested",
                stores: access != Access::Detached,
                ..Report::default()
            },
            game_id,
            app_id,
            access,
            own: None,
            stranger: "replaced",
            held: BTreeMap::new(),
            record: None,
            pending: None,
            steps: 0,
            last_write: None,
            build: String::new(),
            marks: BTreeMap::new(),
            trial: None,
            ended: false,
        }
    }

    /// Report the record the run starts with and take its runtime.
    fn restored(&mut self, source: &'static str, candidate: Candidate) -> PlayerRuntime {
        let Candidate {
            runtime,
            preparation,
            save,
            changed,
        } = candidate;
        if changed {
            eprintln!(
                "Progress: a startup system changed the restored record; \
                 the first save keeps the one on disk"
            );
        }
        self.record = Some(save);
        self.report = Report {
            start: "restored",
            restored_from: Some(source),
            preparation_hash: Some(preparation.preparation_hash),
            source_schema_version: Some(preparation.source_schema_version),
            target_schema_version: Some(preparation.target_schema_version),
            seed: runtime.engine().seed(),
            changed_at_startup: changed,
            ..std::mem::take(&mut self.report)
        };
        runtime
    }

    /// The state of a game without a contract.
    #[cfg(test)]
    pub(super) fn for_test(app_id: &str) -> Self {
        Self::new(app_id.into(), None, Access::Detached)
    }

    /// A game's `host.save_progress`. Requests of one tick, and those that find an earlier one
    /// still waiting, become one save of the newest state.
    pub(super) fn request(&mut self, label: String) {
        self.report.requests = self.report.requests.saturating_add(1);
        match &mut self.pending {
            Some(pending) => pending.label = label,
            None => self.pending = Some(Pending::new(label)),
        }
    }

    /// Before a simulation step: mark the restored record as being tried.
    pub(super) fn before_step(&mut self, store: &SaveStore) {
        let steps = self.steps;
        let Some(trial) = self.trial.as_mut().filter(|trial| trial.started.is_none()) else {
            return;
        };
        trial.started = Some(steps);
        *self.marks.entry(trial.revision.clone()).or_default() += 1;
        self.put_marks(store);
    }

    /// The first ticks ran, or the run ended without a failure.
    fn pass_trial(&mut self, store: &SaveStore) {
        if let Some(trial) = self.trial.take()
            && self.marks.remove(&trial.revision).is_some()
        {
            self.put_marks(store);
        }
    }

    fn put_marks(&self, store: &SaveStore) {
        if let Err(error) = store.put_launch_marks(&self.build, &self.marks) {
            eprintln!(
                "Progress: the launch mark was not written: {}",
                plain(&error)
            );
        }
    }

    /// After a simulation step: run the requested save, if any, once the world has no pending
    /// transition and a failed attempt is due again. `Some(Ok(true))` means a record was
    /// written. Only the first failure of a request is an outcome; the attempts after it are
    /// counted.
    pub(super) fn after_step(
        &mut self,
        runtime: &PlayerRuntime,
        store: &SaveStore,
    ) -> Option<Result<bool>> {
        self.steps += 1;
        if self
            .trial
            .as_ref()
            .and_then(|trial| trial.started)
            .is_some_and(|started| self.steps - started >= TRIAL_STEPS)
        {
            self.pass_trial(store);
        }
        let pending = self.pending.as_ref()?;
        if self.steps < pending.due || !runtime.progress_settled() {
            return None;
        }
        let repeated = pending.failures > 0;
        let outcome = self.attempt(runtime, store)?;
        (!repeated || self.pending.is_none()).then_some(outcome)
    }

    fn attempt(&mut self, runtime: &PlayerRuntime, store: &SaveStore) -> Option<Result<bool>> {
        let mut pending = self.pending.take()?;
        let error = match self.save(runtime, store, &pending) {
            Ok(written) => {
                if pending.failures > 0 {
                    eprintln!("Progress: saved after {} failed attempts", pending.failures);
                }
                if written {
                    self.note_frequency();
                }
                return Some(Ok(written));
            }
            Err(SaveError::Refused(error)) => error,
            Err(SaveError::Storage(error)) => {
                self.report.failed_attempts += 1;
                pending.failures = pending.failures.saturating_add(1);
                pending.due = self.steps + RETRY_STEPS;
                self.pending = Some(pending);
                error
            }
        };
        Some(Err(format!("Progress was not saved: {}", plain(&error))))
    }

    /// An attempt now for a request that still waits, before its state is gone.
    pub(super) fn flush(
        &mut self,
        runtime: &PlayerRuntime,
        store: &SaveStore,
    ) -> Option<Result<bool>> {
        self.pending.as_ref()?;
        if !runtime.progress_settled() {
            return Some(Err(
                "Progress was not saved: a world transition was still pending".into(),
            ));
        }
        self.attempt(runtime, store)
    }

    fn note_frequency(&mut self) {
        let close = match self.last_write {
            Some((step, close)) if self.steps - step < FREQUENT_STEPS => close + 1,
            _ => 1,
        };
        self.last_write = Some((self.steps, close));
        if close == FREQUENT_WRITES && !self.report.too_frequent {
            self.report.too_frequent = true;
            eprintln!(
                "Progress: the game saves a changed record many times a second; \
                 each save blocks a tick, and the previous slot is no real reserve"
            );
        }
    }

    fn save(
        &mut self,
        runtime: &PlayerRuntime,
        store: &SaveStore,
        pending: &Pending,
    ) -> std::result::Result<bool, SaveError> {
        // Refuses a co-op session and a game without a contract, and validates the world.
        let save = runtime
            .capture_progress(&pending.label)
            .map_err(SaveError::Refused)?;
        if self.access == Access::Detached {
            self.report.not_stored += 1;
            return Ok(false);
        }
        let json = serde_json::to_string(&save).map_err(|e| SaveError::Refused(e.to_string()))?;
        let updated_at = format!("tick-{}", runtime.engine().tick());
        let item = progress_item(&self.app_id, AUTO, &save, &json, updated_at);
        let record = domain_hash(&save).map_err(SaveError::Refused)?;
        let written = store
            .write_progress(
                item,
                ProgressGuard {
                    own: self.own.as_deref(),
                    unchanged: &|json| holds(json, &record),
                    hold: &|json| {
                        let revision = crate::digest(json.as_bytes());
                        self.held.get(&revision).copied().or_else(|| {
                            // What this run wrote, or a launch restored, passes this too.
                            let restorable = no_panic(|| {
                                let save =
                                    ProgressSave::from_json(json).map_err(|e| e.to_string())?;
                                progress::prepare(save).map_err(|e| e.to_string())
                            });
                            restorable.is_err().then_some(UNRESTORABLE)
                        })
                    },
                    stranger: self.stranger,
                    move_unopened: pending.failures > 0,
                },
            )
            .map_err(SaveError::Storage)?;
        self.record = Some(save);
        self.stranger = "replaced";
        match written {
            ProgressWrite::Unchanged { revision } => {
                self.own = Some(revision);
                self.report.unchanged += 1;
                Ok(false)
            }
            ProgressWrite::Written { revision, kept } => {
                self.own = Some(revision);
                self.report.writes += 1;
                for record in kept {
                    self.note_kept(Some(record));
                }
                Ok(true)
            }
        }
    }

    /// The runtime is about to be replaced by an exact load or a scene reload: a request that
    /// still waits is saved from the outgoing one, or reported.
    pub(super) fn before_replace(
        &mut self,
        runtime: &PlayerRuntime,
        store: &SaveStore,
    ) -> Option<Result<bool>> {
        let outcome = self.flush(runtime, store);
        self.pending = None;
        outcome
    }

    /// The runtime was replaced. When the record it holds is not the one on disk, the next
    /// save must not treat that one as its own.
    pub(super) fn runtime_replaced(&mut self, runtime: &PlayerRuntime, store: &SaveStore) {
        let Some(game_id) = self
            .game_id
            .as_ref()
            .filter(|_| self.access != Access::Detached)
        else {
            return;
        };
        let held = runtime.capture_progress("").ok();
        let hash = held.as_ref().and_then(|save| domain_hash(save).ok());
        let disk = read_progress(store, &progress_slot_id(&self.app_id, game_id, AUTO));
        self.own = match (hash, disk.save, disk.revision) {
            (Some(hash), Some((json, _)), Some(Revision::Known(revision)))
                if holds(&json, &hash) =>
            {
                revision
            }
            _ => None,
        };
        self.stranger = "quick-load";
        self.record = held;
    }

    /// The record a scene hot reload enters with: what a relaunch would restore.
    pub(super) fn record(&self) -> Option<ProgressSave> {
        self.record.clone()
    }

    /// The run ended: a save that still waits runs now, or is reported. Only the first call
    /// counts. A run that `failed` in its first ticks leaves the mark on its record.
    pub(super) fn finish(
        &mut self,
        runtime: &PlayerRuntime,
        store: &SaveStore,
        failed: bool,
    ) -> Option<Result<bool>> {
        if std::mem::replace(&mut self.ended, true) {
            return None;
        }
        if !failed {
            self.pass_trial(store);
        }
        let outcome = self.flush(runtime, store);
        self.report.waiting = self.pending.is_some();
        outcome
    }

    /// `null` for a game without a contract.
    pub(super) fn report(&self) -> serde_json::Value {
        self.game_id
            .as_ref()
            .and_then(|_| serde_json::to_value(&self.report).ok())
            .unwrap_or_default()
    }

    fn note_kept(&mut self, kept: Option<KeptRecord>) {
        let Some(KeptRecord {
            file,
            reason,
            moved,
            dropped,
        }) = kept
        else {
            return;
        };
        if moved {
            eprintln!("Progress: a slot file that could not be read is kept as {file}");
        } else {
            let name = file.rsplit('/').next().unwrap_or_default();
            let by = if reason == UNRESTORABLE {
                " in a version that can restore it"
            } else {
                ""
            };
            eprintln!(
                "Progress: a record this run did not start from is kept ({reason}) as {file}; \
                 --restore-kept {name} brings it back{by}"
            );
        }
        if dropped > 0 {
            eprintln!("Progress: removed {dropped} older kept record ({reason})");
        }
        self.report.kept += 1;
        if self.report.kept_files.len() == REPORTED_KEPT {
            self.report.kept_files.remove(0);
        }
        self.report.kept_files.push(file);
    }
}

impl Pending {
    fn new(label: String) -> Self {
        Self {
            label,
            failures: 0,
            due: 0,
        }
    }
}

/// The value of a flag that names one kept record.
pub(super) fn parse_kept_name(name: String) -> Result<String> {
    match kept_name(&name) {
        Some(_) => Ok(name),
        None => Err(
            "--restore-kept requires the file name of a kept record, as 000001-auto-REASON.json"
                .into(),
        ),
    }
}

struct Candidate {
    runtime: PlayerRuntime,
    preparation: ProgressPreparation,
    save: ProgressSave,
    /// Startup left another record in the world.
    changed: bool,
}

/// A fresh entry with `save` that passed every launch check.
fn candidate(
    package: &VerifiedPackage,
    save: ProgressSave,
    admit: &dyn Fn(&mut PlayerRuntime) -> Result<()>,
) -> Result<Candidate> {
    no_panic(|| {
        let (mut runtime, preparation) = PlayerRuntime::from_progress(package, save.clone())?;
        admit(&mut runtime)?;
        // A capture that fails here leaves the same doubt as one that differs.
        let hash = |data: &serde_json::Value| engine_core::canonical_hash(data).ok();
        let held = runtime.capture_progress("").ok();
        let held = held.and_then(|held| hash(&held.data));
        let changed = held.is_none() || held != hash(&preparation.data);
        Ok(Candidate {
            runtime,
            preparation,
            save,
            changed,
        })
    })
}

/// Game callbacks run on a record from disk: a panic there rejects the record, not the launch.
fn no_panic<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|panic| {
        let message = panic
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| panic.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        Err(format!("the game panicked: {message}"))
    })
}

/// The game's data and the engine's durable sections. The label, seed, summary and provenance
/// describe one save, not the progress it holds.
fn domain_hash(save: &ProgressSave) -> Result<String> {
    engine_core::canonical_hash(&(&save.game_id, save.schema_version, &save.data, &save.engine))
}
fn holds(json: &str, hash: &str) -> bool {
    ProgressSave::from_json(json)
        .is_ok_and(|save| domain_hash(&save).is_ok_and(|found| found == hash))
}

/// One bounded plain line; a structured `ProgressError` becomes `code: message`.
fn plain(error: &str) -> String {
    let text = serde_json::from_str::<progress::ProgressError>(error).map_or_else(
        |_| error.to_owned(),
        |e| format!("{}: {}", e.code, e.message),
    );
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect()
}

#[cfg(test)]
#[path = "desktop_progress_tests.rs"]
mod tests;
