//! Saves across updates (H4, H7.7, H16, F4; `docs/mobile-hosts.md` "Saves across updates").
//!
//! `restore` runs the restore matrix at prepare: (1) the exact slot when it decodes, its
//! generation in `saves/mobile-host.json` is at least the progress generation and the policy is
//! not `progress_only`; (2) else the durable progress `auto` slot, then `previous`, through the
//! game's `ProgressContract` (migrations run in `progress::prepare`); (3) files that nothing
//! restores start the handle in RECOVERY with the disk untouched; (4) progress items of
//! another `game_id` only move to `saves/foreign/<game_id>/` and the game starts fresh; (5) fresh.
//! A game without a contract keeps exact-or-RECOVERY.
//!
//! One save job per trigger (every 10 s of ACTIVE time, every exit from ACTIVE, a
//! `persistence.flush` request): the engine thread validates (F7) and captures the progress
//! envelope, its commit basis and the exact save from the same state, and the `engine-save`
//! worker writes progress `previous`, progress `auto`, the pending superseded move, the exact
//! slot and `mobile-host.json`, in that order. `poll` reports each finished job to the platform
//! driver once (J3, J5(c)): a job is reported only after its exact slot or a `mobile-host.json`
//! that marks the old exact slot older is on disk, so no restore can take an exact slot below
//! the job's progress slots. The journal is written only on the engine thread: right
//! after a job is enqueued, after `restorable_slots` and after each `committed`.
use super::{
    ffi::WakeHandle,
    lifecycle::Effective,
    services::{CommitBasis, Services},
};
use crate::{
    RestorePolicy, Result, SaveStore, SlotRevisionGuard, StorageRequest, VerifiedPackage,
    native::{PlayerRuntime, SlotSave, runtime::progress_slot_id},
    storage::MOBILE_HOST_STATE,
};
use engine_runtime::progress::ProgressSave;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        mpsc::{Receiver, Sender, channel},
    },
    thread::JoinHandle,
    time::Instant,
};

/// Default autosave cadence in ticking ACTIVE time.
const AUTOSAVE_ACTIVE_MS: u64 = 10_000;
/// Backups kept by `start_new`, and superseded exact slots kept after a progress restore.
const BACKUPS_KEPT: u64 = 3;
const SUPERSEDED_KEPT: usize = 3;
/// F4 `EXPORT_SAVES` bounds.
const EXPORT_MAX_FILES: usize = 64;
const EXPORT_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Commit-barrier slot ids (J5).
const AUTO: u8 = 0;
const PREVIOUS: u8 = 1;
const HOST_FORMAT: &str = "engine.mobile-host@1";
const BACKGROUND_SAVED: &str = "background_saved";
const PROGRESS_LABEL: &str = "Mobile autosave";

pub(crate) struct Restored {
    pub runtime: PlayerRuntime,
    pub loaded: bool,
    pub restored_checkpoint_hash: Option<String>,
    /// `Some(reason)` starts the handle in RECOVERY (restore matrix step 3).
    pub recovery: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trigger {
    Autosave,
    Exit,
    /// A `persistence.flush` request (its id).
    Flush(u64),
}

/// The state `saves/mobile-host.json` records. The worker is its only writer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct HostState {
    exact: u64,
    progress: u64,
    run: u64,
    last_exit: Option<String>,
}
impl HostState {
    /// Missing or unreadable: equal generations and no last exit.
    fn read(dir: &Path) -> Self {
        let value = fs::read(dir.join(MOBILE_HOST_STATE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .filter(|value| value["format"] == HOST_FORMAT);
        let Some(value) = value else {
            return Self::default();
        };
        let generations = &value["generations"];
        match (
            generations["exact"].as_u64(),
            generations["progress"].as_u64(),
        ) {
            (Some(exact), Some(progress)) => Self {
                exact,
                progress,
                run: value["run_generation"].as_u64().unwrap_or(0),
                last_exit: (value["last_exit"] == BACKGROUND_SAVED)
                    .then(|| BACKGROUND_SAVED.to_owned()),
            },
            _ => Self::default(),
        }
    }
    fn json(&self) -> Value {
        let mut value = json!({
            "format": HOST_FORMAT,
            "generations": {"exact": self.exact, "progress": self.progress},
            "run_generation": self.run,
        });
        if let Some(exit) = &self.last_exit {
            value["last_exit"] = json!(exit);
        }
        value
    }
}

/// Where the commit basis of a progress write comes from.
#[derive(Clone)]
enum Basis {
    /// Captured with the bytes by this process (`None` without the platform plugin).
    Kept(Option<CommitBasis>),
    /// Bytes read at launch: decoded from their own envelope at the report.
    Launch(Box<ProgressSave>),
}

/// The last `auto` bytes this process wrote or read at launch: the next job's `previous`.
#[derive(Clone)]
struct LastAuto {
    json: String,
    save: ProgressSave,
    basis: Basis,
}

/// The observed revision of a progress slot; `Unknown` after a failed write (re-read first).
#[derive(Clone, Debug)]
enum Revision {
    Known(Option<String>),
    Unknown,
}

/// The old exact slot, moved to `saves/superseded/<build>/` by the first job of the new run that
/// completes a progress write, before that job's exact write.
struct Superseded {
    file: PathBuf,
    build: String,
}

/// One save job: everything the engine thread captured at one tick boundary.
struct SaveJob {
    trigger: Trigger,
    /// The `persistence.flush` this job settles (its id, the capture's tick), own or carried
    /// over from a job it replaced.
    flush: Option<(u64, u64)>,
    progress: Option<(ProgressSave, Option<CommitBasis>)>,
    exact: SlotSave,
}

enum Job {
    Save(Box<SaveJob>),
    /// A lifecycle change: `last_exit` after any queued job, written alone (no report, no wake).
    HostState {
        background: bool,
    },
    /// Answered once every earlier job has finished.
    Flush(Sender<()>),
    /// Test only: a write that does not finish until released.
    #[cfg(test)]
    Hold(Receiver<()>),
}

/// A finished save job, reported by `poll` on the engine thread.
struct JobDone {
    /// The progress writes that completed, with the source of their basis.
    progress: Vec<(u8, Basis)>,
    /// The exact slot or `mobile-host.json` was written: otherwise not reported.
    settled: bool,
    generations: (u64, u64),
    superseded: Option<String>,
    errors: Vec<String>,
    flush: Option<(u64, u64)>,
}

/// What the worker keeps between jobs. Locked by the worker while a job runs and by the engine
/// thread only while the worker is idle (restore, `start_new`).
struct Disk {
    store: Arc<SaveStore>,
    dir: PathBuf,
    app_id: String,
    host: HostState,
    last_auto: Option<LastAuto>,
    auto_revision: Revision,
    previous_revision: Revision,
    superseded: Option<Superseded>,
    /// The most recent finished save job wrote its exact slot (and, with a contract, `auto`).
    last_job_saved: bool,
}
impl Disk {
    fn run(&mut self, job: SaveJob) -> JobDone {
        let generation = self.host.exact.max(self.host.progress) + 1;
        let mut done = JobDone {
            progress: Vec::new(),
            settled: false,
            generations: (self.host.exact, self.host.progress),
            superseded: None,
            errors: Vec::new(),
            flush: job.flush,
        };
        if let Some((save, basis)) = job.progress {
            if let Some(last) = self.last_auto.take() {
                match self.put_progress(PREVIOUS, &last.json, &last.save, generation) {
                    Ok(()) => done.progress.push((PREVIOUS, last.basis.clone())),
                    Err(error) => done.errors.push(format!("progress previous: {error}")),
                }
                self.last_auto = Some(last);
            }
            let written = serde_json::to_string(&save)
                .map_err(|e| e.to_string())
                .and_then(|json| {
                    self.put_progress(AUTO, &json, &save, generation)
                        .map(|()| json)
                });
            match written {
                Ok(json) => {
                    done.progress.push((AUTO, Basis::Kept(basis.clone())));
                    self.last_auto = Some(LastAuto {
                        json,
                        save,
                        basis: Basis::Kept(basis),
                    });
                    self.host.progress = generation;
                }
                Err(error) => {
                    // J5(c): no exact slot and no `mobile-host.json` after a failed `auto`.
                    done.errors.push(format!("progress auto: {error}"));
                    self.last_job_saved = false;
                    return done;
                }
            }
            if let Some(old) = self.superseded.take() {
                match self.supersede(old) {
                    Ok(name) => done.superseded = name,
                    Err(error) => done.errors.push(format!("superseded: {error}")),
                }
            }
        }
        let exact = if injected("exact") {
            Err("injected exact write failure".to_owned())
        } else {
            job.exact
                .into_put()
                .and_then(|put| self.store.execute(put))
                .map(|_| ())
        };
        match exact {
            Ok(()) => self.host.exact = generation,
            Err(error) => done.errors.push(format!("exact: {error}")),
        }
        let exact_written = self.host.exact == generation;
        // A failed exact write still records the generations, so the next restore takes progress.
        match self.write_host() {
            Ok(()) => done.settled = true,
            Err(error) => done.errors.push(format!("{MOBILE_HOST_STATE}: {error}")),
        }
        done.settled |= exact_written;
        // With a contract this point is reached only after `auto` was written.
        self.last_job_saved = exact_written;
        done.generations = (self.host.exact, self.host.progress);
        done
    }
    fn put_progress(
        &mut self,
        slot: u8,
        json: &str,
        save: &ProgressSave,
        generation: u64,
    ) -> Result<()> {
        let name = if slot == AUTO { "auto" } else { "previous" };
        if injected(name) {
            return Err(format!("injected {name} write failure"));
        }
        let id = progress_slot_id(&self.app_id, &save.game_id, name);
        let observed = if slot == AUTO {
            &self.auto_revision
        } else {
            &self.previous_revision
        };
        let expected = match observed.clone() {
            Revision::Known(revision) => revision,
            Revision::Unknown => read_revision(&self.store, &id)?,
        };
        let revision = crate::digest(json.as_bytes());
        let item = json!({
            "id": id,
            "slot": name,
            "label": save.label,
            "format": save.format,
            "game_id": save.game_id,
            "schema_version": save.schema_version,
            "revision": revision,
            "updated_at": format!("generation-{generation}"),
            "json": json,
        });
        let result = self.store.execute(StorageRequest::Put {
            item,
            expected_revision: SlotRevisionGuard::Expected(expected),
        });
        let observed = match &result {
            Ok(_) => Revision::Known(Some(revision)),
            // A revision conflict or size error fails this write only; the next job re-reads.
            Err(_) => Revision::Unknown,
        };
        if slot == AUTO {
            self.auto_revision = observed;
        } else {
            self.previous_revision = observed;
        }
        result.map(|_| ())
    }
    /// Move the old exact slot once per build; an existing directory skips the move and the
    /// exact write then replaces the slot. Keeps the newest three by modification time.
    fn supersede(&self, old: Superseded) -> Result<Option<String>> {
        let root = self.dir.join("superseded");
        let target = root.join(&old.build);
        if target.exists() || !old.file.is_file() {
            return Ok(None);
        }
        fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        let name = old.file.file_name().ok_or("superseded slot has no name")?;
        fs::rename(&old.file, target.join(name)).map_err(|e| e.to_string())?;
        let mut kept = Vec::new();
        for entry in fs::read_dir(&root).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let metadata = entry.metadata().map_err(|e| e.to_string())?;
            if metadata.is_dir() {
                kept.push((
                    metadata.modified().map_err(|e| e.to_string())?,
                    entry.path(),
                ));
            }
        }
        kept.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
        for (_, path) in kept.iter().skip(SUPERSEDED_KEPT) {
            fs::remove_dir_all(path).map_err(|e| e.to_string())?;
        }
        Ok(Some(format!("superseded/{}", old.build)))
    }
    fn write_host(&self) -> Result<()> {
        if injected("host") {
            return Err("injected host state write failure".into());
        }
        let bytes = serde_json::to_vec(&self.host.json()).map_err(|e| e.to_string())?;
        crate::lab_core::write_atomic_bytes(&self.dir, MOBILE_HOST_STATE, &bytes)
    }
    /// `background_saved` only when the most recent finished save job saved; a change only.
    fn host_state(&mut self, background: bool) {
        let exit = (background && self.last_job_saved).then(|| BACKGROUND_SAVED.to_owned());
        if exit != self.host.last_exit {
            self.host.last_exit = exit;
            if let Err(error) = self.write_host() {
                eprintln!("engine-mobile: {MOBILE_HOST_STATE} write failed: {error}");
            }
        }
    }
}

/// Debug builds only: `ENGINE_MOBILE_FAIL_WRITES` names writes (`previous`, `auto`, `exact`,
/// `host`) that fail in every save job, for the write-failure tests.
fn injected(write: &str) -> bool {
    cfg!(debug_assertions)
        && std::env::var("ENGINE_MOBILE_FAIL_WRITES")
            .is_ok_and(|names| names.split(',').any(|name| name == write))
}

fn read_revision(store: &SaveStore, id: &str) -> Result<Option<String>> {
    let item = store.execute(StorageRequest::Get { id: id.to_owned() })?;
    Ok(item["revision"].as_str().map(str::to_owned))
}

#[derive(Default)]
struct Stats {
    /// Save jobs the worker finished.
    finished: u64,
    /// Autosave jobs whose exact write succeeded or failed.
    autosaves: u64,
    autosave_failures: u64,
    /// Write time of the last autosave job, on the worker.
    write_ms: Option<f64>,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    closed: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    stats: Mutex<Stats>,
    disk: Mutex<Disk>,
    wake: Mutex<Option<WakeHandle>>,
}
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The save worker (`engine-save` thread): runs the queue in order. The store
/// publishes by temp file + fsync + rename, so a reader sees the old record or the new one.
struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    fn spawn(shared: Arc<Shared>, done: Sender<JobDone>) -> Self {
        let state = shared.clone();
        let thread = std::thread::Builder::new()
            .name("engine-save".into())
            .spawn(move || {
                while let Some(job) = state.next() {
                    match job {
                        Job::Save(job) => state.save(*job, &done),
                        Job::HostState { background } => lock(&state.disk).host_state(background),
                        Job::Flush(reply) => {
                            let _ = reply.send(());
                        }
                        #[cfg(test)]
                        Job::Hold(release) => {
                            let _ = release.recv();
                        }
                    }
                }
            })
            .expect("spawn engine-save thread");
        Self {
            shared,
            thread: Some(thread),
        }
    }
    fn push(&self, job: Job) {
        lock(&self.shared.queue).jobs.push_back(job);
        self.shared.ready.notify_one();
    }
    /// Remove a queued save job that has not started; host-state items stay in place. Returns
    /// whether one was removed and the `persistence.flush` id it carried.
    fn replace_queued_save(&self) -> (bool, Option<u64>) {
        let mut queue = lock(&self.shared.queue);
        let before = queue.jobs.len();
        let mut flush = None;
        queue.jobs.retain(|job| match job {
            Job::Save(save) => {
                flush = flush.or(save.flush.map(|(id, _)| id));
                false
            }
            _ => true,
        });
        (queue.jobs.len() != before, flush)
    }
    fn flush(&self) {
        let (reply, done) = channel();
        self.push(Job::Flush(reply));
        let _ = done.recv();
    }
}
impl Shared {
    fn next(&self) -> Option<Job> {
        let mut queue = lock(&self.queue);
        loop {
            if let Some(job) = queue.jobs.pop_front() {
                return Some(job);
            }
            if queue.closed {
                return None;
            }
            queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
    }
    fn save(&self, job: SaveJob, done: &Sender<JobDone>) {
        let started = Instant::now();
        let trigger = job.trigger;
        let finished = lock(&self.disk).run(job);
        for error in &finished.errors {
            eprintln!("engine-mobile: save failed: {error}");
        }
        {
            let mut stats = lock(&self.stats);
            stats.finished += 1;
            if trigger == Trigger::Autosave {
                if finished.errors.is_empty() {
                    stats.autosaves += 1;
                    stats.write_ms = Some(started.elapsed().as_secs_f64() * 1000.);
                } else {
                    stats.autosave_failures += 1;
                }
            }
        }
        let _ = done.send(finished);
        // C8: one wake per finished save job; the handle coalesces until the next poll or frame.
        if let Some(wake) = lock(&self.wake).as_ref() {
            wake.wake();
        }
    }
}
impl Drop for Worker {
    /// Closing the queue lets the worker finish queued writes before it exits.
    fn drop(&mut self) {
        lock(&self.shared.queue).closed = true;
        self.shared.ready.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One progress slot read at launch.
#[derive(Default)]
struct SlotRead {
    revision: Option<Revision>,
    save: Option<(String, ProgressSave)>,
    error: Option<String>,
}
fn read_progress(store: &SaveStore, id: &str) -> SlotRead {
    let item = match store.execute(StorageRequest::Get { id: id.to_owned() }) {
        Ok(item) => item,
        Err(error) => {
            return SlotRead {
                revision: Some(Revision::Unknown),
                error: Some(error),
                ..SlotRead::default()
            };
        }
    };
    let revision = Some(Revision::Known(
        item["revision"].as_str().map(str::to_owned),
    ));
    let Some(json) = item["json"].as_str() else {
        return SlotRead {
            revision,
            ..SlotRead::default()
        };
    };
    match ProgressSave::from_json(json) {
        Ok(save) => SlotRead {
            revision,
            save: Some((json.to_owned(), save)),
            error: None,
        },
        Err(error) => SlotRead {
            revision,
            save: None,
            error: Some(error.to_string()),
        },
    }
}

/// A directory name taken from save data (a `game_id` or a build id): ASCII letters, digits,
/// `-`, `_` and `.`, starting with a letter or digit, at most 200 bytes.
fn path_component(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// The top-level slot records under `saves/` (every regular `*.json` but the host state).
fn top_level_records(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut records = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if entry.file_type().map_err(|e| e.to_string())?.is_file()
            && path.extension().is_some_and(|ext| ext == "json")
            && entry.file_name() != MOBILE_HOST_STATE
        {
            records.push(path);
        }
    }
    Ok(records)
}

struct RestoreDisk<'a> {
    host: HostState,
    last_auto: Option<LastAuto>,
    auto: &'a SlotRead,
    previous: &'a SlotRead,
    superseded: Option<Superseded>,
}

pub(crate) struct Saves {
    store: Arc<SaveStore>,
    shared: Arc<Shared>,
    worker: Worker,
    done: Receiver<JobDone>,
    dir: PathBuf,
    app_id: String,
    package: VerifiedPackage,
    policy: RestorePolicy,
    /// The registered progress contract's `game_id`.
    game_id: Option<String>,
    /// Save jobs pushed, and those removed from the queue before they started.
    sent: u64,
    replaced: u64,
    /// Save jobs enqueued and not yet reported by `poll` (`EH_STATE_SAVE_IN_FLIGHT`).
    outstanding: u64,
    /// The progress slots on disk, reported by the next `poll` (J5(a)).
    launch_set: Option<Vec<(u8, ProgressSave)>>,
    /// The id of a `persistence.flush` the next H16 saves.
    flush_requested: Option<u64>,
    path: &'static str,
    loaded: bool,
    restored_tick: Option<u64>,
    recovery: bool,
    exact_incompatible: Option<String>,
    schema: Option<(u32, u32)>,
    preparation_hash: Option<String>,
    previous_exit: Option<String>,
    generations: (u64, u64),
    jobs: u64,
    commits: u64,
    slot_reports: u64,
    /// The slot ids of the last `restorable_slots` call.
    restorable: Vec<u8>,
    last_error: Option<String>,
    superseded: Option<String>,
    next_autosave_ms: u64,
    /// Engine-thread cost of the last autosave (validate, capture, enqueue).
    autosave_ms: Option<f64>,
    start_new: Option<(String, String)>,
}
impl Saves {
    pub fn open(data_dir: &Path, package: &VerifiedPackage) -> Result<Self> {
        Self::with_store(data_dir.join("saves"), package.clone())
    }
    /// The worker starts here, at prepare, so no frame pays for the thread spawn.
    fn with_store(dir: PathBuf, package: VerifiedPackage) -> Result<Self> {
        let app_id = package.config.app_id.clone();
        let store = Arc::new(SaveStore::open(&dir, &app_id)?);
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            ready: Condvar::new(),
            stats: Mutex::default(),
            disk: Mutex::new(Disk {
                store: store.clone(),
                dir: dir.clone(),
                app_id: app_id.clone(),
                host: HostState::default(),
                last_auto: None,
                auto_revision: Revision::Unknown,
                previous_revision: Revision::Unknown,
                superseded: None,
                last_job_saved: false,
            }),
            wake: Mutex::new(None),
        });
        let (sender, done) = channel();
        Ok(Self {
            worker: Worker::spawn(shared.clone(), sender),
            shared,
            done,
            store,
            dir,
            app_id,
            policy: package.config.restore,
            package,
            game_id: None,
            sent: 0,
            replaced: 0,
            outstanding: 0,
            launch_set: None,
            flush_requested: None,
            path: "fresh",
            loaded: false,
            restored_tick: None,
            recovery: false,
            exact_incompatible: None,
            schema: None,
            preparation_hash: None,
            previous_exit: None,
            generations: (0, 0),
            jobs: 0,
            commits: 0,
            slot_reports: 0,
            restorable: Vec::new(),
            last_error: None,
            superseded: None,
            next_autosave_ms: AUTOSAVE_ACTIVE_MS,
            autosave_ms: None,
            start_new: None,
        })
    }
    /// C8: the worker wakes the shell once per finished save job (handed over at bind).
    pub fn set_wake(&mut self, wake: WakeHandle) {
        *lock(&self.shared.wake) = Some(wake);
    }

    /// The restore matrix. Nothing on disk is written here; a superseded or foreign move is
    /// the only change, and a superseded move waits for the first progress write.
    pub fn restore(&mut self, fresh: PlayerRuntime) -> Result<Restored> {
        let mut host = HostState::read(&self.dir);
        self.previous_exit = host.last_exit.clone();
        self.game_id = engine_runtime::progress::catalog()
            .map_err(|e| e.to_string())?
            .and_then(|catalog| catalog["game_id"].as_str().map(str::to_owned));
        let (auto, previous) = match &self.game_id {
            Some(game_id) => (
                read_progress(
                    &self.store,
                    &progress_slot_id(&self.app_id, game_id, "auto"),
                ),
                read_progress(
                    &self.store,
                    &progress_slot_id(&self.app_id, game_id, "previous"),
                ),
            ),
            None => (SlotRead::default(), SlotRead::default()),
        };
        // J5(a): `auto` and `previous`, whichever parse, on every path.
        self.launch_set = Some(
            [(AUTO, &auto), (PREVIOUS, &previous)]
                .into_iter()
                .filter_map(|(slot, read)| read.save.as_ref().map(|(_, save)| (slot, save.clone())))
                .collect(),
        );

        // Step 1: exact.
        let mut errors = Vec::new();
        match fresh.restore_slot(&self.store, &self.app_id) {
            // An ineligible exact slot is never restored (R3(a) steps 1 and 3). Eligibility
            // only applies to a game with a progress contract: without one, step 2 has
            // nothing to restore and the game keeps exact-or-RECOVERY (EI-737).
            Ok(Some(_)) if self.game_id.is_some() && self.policy == RestorePolicy::ProgressOnly => {
                self.exact_incompatible = Some("restore policy is progress_only".into());
            }
            Ok(Some(_)) if self.game_id.is_some() && host.exact < host.progress => {
                self.exact_incompatible = Some(format!(
                    "exact generation {} is older than progress generation {}",
                    host.exact, host.progress
                ));
            }
            Ok(Some(runtime)) => {
                self.quarantine_unreadable()?;
                let last_auto = auto.save.clone().map(|(json, save)| LastAuto {
                    basis: Basis::Launch(Box::new(save.clone())),
                    json,
                    save,
                });
                return self.restored(
                    "exact",
                    runtime,
                    RestoreDisk {
                        host,
                        last_auto,
                        auto: &auto,
                        previous: &previous,
                        superseded: None,
                    },
                );
            }
            Ok(None) => {}
            Err(error) => {
                errors.push(error.clone());
                self.exact_incompatible = Some(error);
            }
        }

        // Step 2: progress `auto`, then `previous`.
        if self.game_id.is_some() {
            for (path, read) in [("progress", &auto), ("previous", &previous)] {
                let Some((json, save)) = &read.save else {
                    errors.extend(read.error.clone());
                    continue;
                };
                match PlayerRuntime::from_progress(&self.package, save.clone()) {
                    Ok((runtime, preparation)) => {
                        self.schema = Some((
                            preparation.source_schema_version,
                            preparation.target_schema_version,
                        ));
                        self.preparation_hash = Some(preparation.preparation_hash);
                        self.quarantine_unreadable()?;
                        let superseded = self.pending_superseded(&fresh);
                        host.run += 1;
                        // A `previous` restore never copies the `auto` that failed over it.
                        let last_auto = (path == "progress").then(|| LastAuto {
                            json: json.clone(),
                            save: save.clone(),
                            basis: Basis::Launch(Box::new(save.clone())),
                        });
                        return self.restored(
                            path,
                            runtime,
                            RestoreDisk {
                                host,
                                last_auto,
                                auto: &auto,
                                previous: &previous,
                                superseded,
                            },
                        );
                    }
                    Err(error) => errors.push(format!("{path}: {error}")),
                }
            }
        }
        // Steps 3-5.
        let records = top_level_records(&self.dir)?;
        if records.is_empty() {
            host.run += 1;
            return self.restored(
                "fresh",
                fresh,
                RestoreDisk {
                    host,
                    last_auto: None,
                    auto: &auto,
                    previous: &previous,
                    superseded: None,
                },
            );
        }
        if let Some(foreign) = self.foreign_game() {
            let target = self.dir.join("foreign").join(&foreign);
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            for record in records {
                let name = record.file_name().ok_or("slot record has no name")?;
                fs::rename(&record, target.join(name)).map_err(|e| e.to_string())?;
            }
            // The host state described the moved slots.
            let _ = fs::rename(
                self.dir.join(MOBILE_HOST_STATE),
                target.join(MOBILE_HOST_STATE),
            );
            let host = HostState {
                run: host.run + 1,
                ..HostState::default()
            };
            self.previous_exit = None;
            return self.restored(
                "foreign",
                fresh,
                RestoreDisk {
                    host,
                    last_auto: None,
                    auto: &auto,
                    previous: &previous,
                    superseded: None,
                },
            );
        }
        let reason = if errors.is_empty() {
            "no save slot restores".to_owned()
        } else {
            errors.join("; ")
        };
        self.recovery = true;
        self.path = "recovery";
        self.init_disk(host, None, &auto, &previous, None);
        eprintln!("engine-mobile: restore_path=recovery");
        Ok(Restored {
            runtime: fresh,
            loaded: false,
            restored_checkpoint_hash: None,
            recovery: Some(reason),
        })
    }
    fn restored(
        &mut self,
        path: &'static str,
        runtime: PlayerRuntime,
        disk: RestoreDisk<'_>,
    ) -> Result<Restored> {
        self.path = path;
        self.loaded = matches!(path, "exact" | "progress" | "previous");
        self.restored_tick = self.loaded.then(|| runtime.engine().tick());
        let restored_checkpoint_hash = self
            .loaded
            .then(|| engine_core::canonical_hash(&runtime.engine().checkpoint()?))
            .transpose()?;
        self.init_disk(
            disk.host,
            disk.last_auto,
            disk.auto,
            disk.previous,
            disk.superseded,
        );
        eprintln!("engine-mobile: restore_path={path}");
        Ok(Restored {
            runtime,
            loaded: self.loaded,
            restored_checkpoint_hash,
            recovery: None,
        })
    }
    /// The worker is idle at prepare: hand it the state it owns from now on.
    fn init_disk(
        &mut self,
        host: HostState,
        last_auto: Option<LastAuto>,
        auto: &SlotRead,
        previous: &SlotRead,
        superseded: Option<Superseded>,
    ) {
        self.generations = (host.exact, host.progress);
        let mut disk = lock(&self.shared.disk);
        disk.host = host;
        disk.last_auto = last_auto;
        disk.auto_revision = auto.revision.clone().unwrap_or(Revision::Known(None));
        disk.previous_revision = previous.revision.clone().unwrap_or(Revision::Known(None));
        disk.superseded = superseded;
        disk.last_job_saved = false;
    }
    /// A launch that restores moves every unreadable top-level record to `superseded/unknown/`
    /// (never deletes): one of them would fail every progress `Put` and so every save job.
    fn quarantine_unreadable(&self) -> Result<()> {
        let bad = self.store.unreadable_records()?;
        if bad.is_empty() {
            return Ok(());
        }
        let target = self.dir.join("superseded").join("unknown");
        fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        for file in bad {
            let name = file.file_name().ok_or("slot record has no name")?;
            let mut to = target.join(name);
            let mut n = 1;
            while to.exists() {
                to = target.join(format!("{}.{n}", name.to_string_lossy()));
                n += 1;
            }
            fs::rename(&file, to).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    /// The exact slot file a progress restore leaves behind, with the build read from it.
    fn pending_superseded(&self, fresh: &PlayerRuntime) -> Option<Superseded> {
        let id = fresh.quick_slot_id(&self.app_id);
        let file = self
            .dir
            .join(format!("{}.json", crate::digest(id.as_bytes())));
        if !file.is_file() {
            return None;
        }
        let build = fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|item| item["build"].as_str().map(str::to_owned))
            .filter(|build| path_component(build))
            .unwrap_or_else(|| "unknown".into());
        Some(Superseded { file, build })
    }
    /// Step 4: the only progress items belong to one other game.
    fn foreign_game(&self) -> Option<String> {
        let own = self.game_id.as_deref()?;
        let items = self.store.execute(StorageRequest::GetAll).ok()?;
        let games: BTreeSet<&str> = items
            .as_array()?
            .iter()
            .filter(|item| item["format"] == "engine-progress-save")
            .filter_map(|item| item["game_id"].as_str())
            .collect();
        let mut games = games.into_iter();
        match (games.next(), games.next()) {
            (Some(game), None) if game != own && path_component(game) => Some(game.to_owned()),
            _ => None,
        }
    }

    /// Capture one save job at the tick boundary and hand it to the worker. F7: the world is
    /// fully validated first, so a save is never written from, and never silently skipped over,
    /// a world complete validation rejects.
    fn enqueue(
        &mut self,
        rt: &mut PlayerRuntime,
        services: &mut Services,
        trigger: Trigger,
    ) -> Result<()> {
        rt.validate_full()?;
        let progress = match self.game_id {
            Some(_) => Some((
                rt.capture_progress(PROGRESS_LABEL)?,
                services.commit_basis(rt.engine().world()),
            )),
            None => None,
        };
        let exact = rt.slot_save(&self.app_id)?;
        let mut flush = match trigger {
            Trigger::Flush(id) => Some(id),
            _ => None,
        };
        // Exit and flush jobs replace a queued save job that has not started; a flush that job
        // carried moves to this one.
        if trigger != Trigger::Autosave {
            let (replaced, carried) = self.worker.replace_queued_save();
            if replaced {
                self.replaced += 1;
                self.outstanding -= 1;
            }
            flush = flush.or(carried);
        }
        self.worker.push(Job::Save(Box::new(SaveJob {
            trigger,
            flush: flush.map(|id| (id, rt.engine().tick())),
            progress,
            exact,
        })));
        self.sent += 1;
        self.outstanding += 1;
        // R3 (f) point 1: this image predates the job's report, so it carries no mark of it.
        services.write_journal();
        Ok(())
    }
    /// The worker has not finished every save job pushed to it.
    fn worker_busy(&self) -> bool {
        self.sent - self.replaced > lock(&self.shared.stats).finished
    }
    /// Wait for every queued job and host-state item.
    fn flush(&self) {
        self.worker.flush();
    }
    /// `terminal_loss` and `destroy`: the exit job lands before the handle goes.
    pub fn drain(&self) {
        self.flush();
    }
    /// L4: one save job on leaving ACTIVE; an error faults the session.
    pub fn on_exit_active(
        &mut self,
        rt: &mut PlayerRuntime,
        services: &mut Services,
    ) -> Result<()> {
        self.enqueue(rt, services, Trigger::Exit)
    }
    /// After the transition's steps: `last_exit` follows the effective state (Fable B1).
    pub fn lifecycle(&mut self, to: Effective) {
        match to {
            Effective::Background => self.worker.push(Job::HostState { background: true }),
            Effective::Active => self.worker.push(Job::HostState { background: false }),
            Effective::Inactive | Effective::Obscured => {}
        }
    }
    /// H4 and `engine_host_poll`: the launch set first, then each finished job once.
    pub fn poll(&mut self, services: &mut Services) -> Result<()> {
        if let Some(set) = self.launch_set.take() {
            let slots: Vec<(u8, CommitBasis)> = set
                .iter()
                .filter_map(|(slot, save)| services.basis_of_progress(save).map(|b| (*slot, b)))
                .collect();
            self.slot_reports += 1;
            self.restorable = slots.iter().map(|(slot, _)| *slot).collect();
            if let Err(error) = services.restorable_slots(&slots) {
                self.last_error = Some(error);
            }
        }
        while let Ok(done) = self.done.try_recv() {
            self.outstanding = self.outstanding.saturating_sub(1);
            self.jobs += 1;
            self.generations = done.generations;
            if done.superseded.is_some() {
                self.superseded = done.superseded;
            }
            if !done.errors.is_empty() {
                self.last_error = Some(done.errors.join("; "));
            }
            if let Some((id, tick)) = done.flush {
                services.flush_settled(
                    id,
                    if done.errors.is_empty() {
                        Ok(tick)
                    } else {
                        Err(())
                    },
                );
            }
            // EI-438: the exact slot on disk could still restore below this job's progress
            // slots; those slots stay on disk, so a later report or launch set covers them.
            if !done.settled || self.game_id.is_none() {
                continue;
            }
            let writes: Vec<(u8, CommitBasis)> = done
                .progress
                .into_iter()
                .filter_map(|(slot, basis)| {
                    match basis {
                        Basis::Kept(basis) => basis,
                        Basis::Launch(save) => services.basis_of_progress(&save),
                    }
                    .map(|basis| (slot, basis))
                })
                .collect();
            if !writes.is_empty() {
                self.commits += 1;
                if let Err(error) = services.committed(&writes) {
                    self.last_error = Some(error);
                }
            }
        }
        Ok(())
    }
    /// H7.7: a `persistence.flush` request is saved at this frame's H16 boundary, where the
    /// runtime can be validated (F7).
    pub fn after_tick(&mut self, _rt: &PlayerRuntime, services: &mut Services) -> Result<()> {
        if let Some(id) = services.take_flush_request() {
            self.flush_requested = Some(id);
        }
        Ok(())
    }
    /// H16: every 10 s of ACTIVE time, and any flush request. A write error is not a fault;
    /// the next interval retries.
    pub fn autosave_due(
        &mut self,
        active_ms: u64,
        rt: &mut PlayerRuntime,
        services: &mut Services,
    ) -> Result<()> {
        if let Some(id) = self.flush_requested.take()
            && let Err(error) = self.enqueue(rt, services, Trigger::Flush(id))
        {
            eprintln!("engine-mobile: flush save failed: {error}");
            self.last_error = Some(error);
            services.flush_settled(id, Err(()));
        }
        if active_ms < self.next_autosave_ms {
            return Ok(());
        }
        // A job still running is not stacked: retry on the next call.
        if self.worker_busy() {
            return Ok(());
        }
        let started = Instant::now();
        match self.enqueue(rt, services, Trigger::Autosave) {
            Ok(()) => self.autosave_ms = Some(started.elapsed().as_secs_f64() * 1000.),
            Err(error) => {
                eprintln!("engine-mobile: autosave failed: {error}");
                lock(&self.shared.stats).autosave_failures += 1;
            }
        }
        self.next_autosave_ms = active_ms + AUTOSAVE_ACTIVE_MS;
        Ok(())
    }
    pub fn in_flight(&self) -> bool {
        self.outstanding > 0
    }
    /// `launch.previous_exit`: the `last_exit` read before the first ACTIVE entry.
    pub fn previous_exit(&self) -> Option<&str> {
        self.previous_exit.as_deref()
    }
    /// F4 `EXPORT_SAVES`; START_NEW is `start_new`.
    pub fn recover(&mut self, action: u32, dir: Option<&Path>) -> Result<Option<PlayerRuntime>> {
        match (action, dir) {
            (super::ffi::EH_RECOVERY_EXPORT_SAVES, Some(dir)) => {
                self.export(dir)?;
                Ok(None)
            }
            _ => Err("recovery_unsupported".into()),
        }
    }
    /// Copy every regular file under `saves/` (recursively, symlinks skipped) into the empty
    /// existing `target`, keeping relative paths. More than 64 files or 64 MiB copies nothing.
    fn export(&self, target: &Path) -> Result<()> {
        self.flush();
        let mut entries = fs::read_dir(target).map_err(|e| format!("export_dir: {e}"))?;
        if entries.next().is_some() {
            return Err("export_dir is not empty".into());
        }
        let mut files = Vec::new();
        let mut bytes = 0;
        let mut pending = vec![self.dir.clone()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let kind = entry.file_type().map_err(|e| e.to_string())?;
                if kind.is_dir() {
                    pending.push(entry.path());
                } else if kind.is_file() {
                    bytes += entry.metadata().map_err(|e| e.to_string())?.len();
                    files.push(entry.path());
                }
                if files.len() > EXPORT_MAX_FILES || bytes > EXPORT_MAX_BYTES {
                    return Err("saves exceed the export bound (64 files, 64 MiB)".into());
                }
            }
        }
        for file in files {
            let relative = file.strip_prefix(&self.dir).map_err(|e| e.to_string())?;
            let copy = target.join(relative);
            if let Some(parent) = copy.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::copy(&file, &copy).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    /// F4 `START_NEW`: move every slot record (and `mobile-host.json`) into `saves/backup-N/`,
    /// keep the newest 3 backups and return `backup-N`. A failed move returns `Err` and deletes
    /// nothing. A job the drain finished is discarded, never reported; the next `poll` reports
    /// the empty launch set (J5(a)).
    pub fn start_new(&mut self, reason: &str) -> Result<String> {
        self.flush();
        let dir = &self.dir;
        let mut backups = backup_numbers(dir)?;
        backups.sort_unstable();
        let n = backups.last().map_or(1, |highest| highest + 1);
        let name = format!("backup-{n}");
        let target = dir.join(&name);
        fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let is_record = entry.file_type().map_err(|e| e.to_string())?.is_file()
                && path.extension().is_some_and(|ext| ext == "json");
            if is_record {
                fs::rename(&path, target.join(entry.file_name())).map_err(|e| e.to_string())?;
            }
        }
        backups.push(n);
        for old in backups.iter().rev().skip(BACKUPS_KEPT as usize) {
            fs::remove_dir_all(dir.join(format!("backup-{old}"))).map_err(|e| e.to_string())?;
        }
        while self.done.try_recv().is_ok() {}
        self.outstanding = 0;
        self.launch_set = Some(Vec::new());
        let run = lock(&self.shared.disk).host.run + 1;
        let empty = SlotRead::default();
        self.init_disk(
            HostState {
                run,
                ..HostState::default()
            },
            None,
            &empty,
            &empty,
            None,
        );
        self.next_autosave_ms = AUTOSAVE_ACTIVE_MS;
        self.path = "start_new";
        self.loaded = false;
        self.recovery = false;
        self.restored_tick = None;
        self.exact_incompatible = None;
        self.schema = None;
        self.preparation_hash = None;
        self.start_new = Some((name.clone(), reason.to_owned()));
        eprintln!("engine-mobile: restore_path=start_new");
        Ok(name)
    }
    /// Never waits for the worker: the report is written on the engine thread every 30 frames.
    pub fn report(&self) -> Value {
        let pending = self.worker_busy();
        let stats = lock(&self.shared.stats);
        json!({
            "path": self.path,
            "restored_tick": self.restored_tick,
            "autosaves": stats.autosaves,
            "autosave_failures": stats.autosave_failures,
            "autosave_ms": self.autosave_ms,
            "autosave_write_ms": stats.write_ms,
            "autosave_pending": pending,
            "start_new": self.start_new.as_ref().map(|(backup, reason)| json!({"backup": backup, "reason": reason})),
            "exact_incompatible": self.exact_incompatible,
            "schema_from": self.schema.map(|(from, _)| from),
            "schema_to": self.schema.map(|(_, to)| to),
            "preparation_hash": self.preparation_hash,
            "previous_exit": self.previous_exit,
            "generations": {"exact": self.generations.0, "progress": self.generations.1},
            "jobs": self.jobs,
            "commits": self.commits,
            "slot_reports": self.slot_reports,
            "restorable": self.restorable,
            "in_flight": self.in_flight(),
            "last_error": self.last_error,
            "superseded": self.superseded,
        })
    }
}

/// The N of every `backup-<N>` directory under `saves/`.
fn backup_numbers(dir: &Path) -> Result<Vec<u64>> {
    let mut numbers = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if let Some(n) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix("backup-"))
            .and_then(|n| n.parse::<u64>().ok())
        {
            numbers.push(n);
        }
    }
    Ok(numbers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saves(dir: PathBuf) -> (tempfile::TempDir, Saves) {
        let (package_dir, _, package) = crate::package::test_package();
        (package_dir, Saves::with_store(dir, package).unwrap())
    }

    #[test]
    fn backups_keep_newest_three() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("saves");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".lock"), b"lock").unwrap();
        fs::write(dir.join("input-x.settings"), b"settings").unwrap();
        let (_package, mut saves) = saves(dir.clone());
        for round in 1..=5 {
            fs::write(dir.join("a.json"), format!("a{round}")).unwrap();
            fs::write(dir.join("b.json"), format!("b{round}")).unwrap();
            assert_eq!(saves.start_new("test").unwrap(), format!("backup-{round}"));
        }
        let mut names: Vec<_> = backup_numbers(&dir).unwrap();
        names.sort_unstable();
        assert_eq!(names, [3, 4, 5]);
        for round in 3..=5 {
            let backup = dir.join(format!("backup-{round}"));
            assert_eq!(
                fs::read_to_string(backup.join("a.json")).unwrap(),
                format!("a{round}")
            );
            assert_eq!(
                fs::read_to_string(backup.join("b.json")).unwrap(),
                format!("b{round}")
            );
        }
        assert!(!dir.join("a.json").exists());
        assert!(dir.join(".lock").exists() && dir.join("input-x.settings").exists());
        assert_eq!(saves.report()["path"], "start_new");
    }

    /// The report is written on the engine thread every 30 frames: it must read the autosave
    /// counters without waiting for a write still on the worker.
    #[test]
    fn report_does_not_wait_for_the_worker() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("saves");
        fs::create_dir_all(&dir).unwrap();
        let (_package, mut saves) = saves(dir);
        let (release, hold) = channel();
        saves.worker.push(Job::Hold(hold));
        saves.sent += 1;
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let _ = release.send(());
        });
        let started = Instant::now();
        let report = saves.report();
        assert!(
            started.elapsed().as_millis() < 1000,
            "report waited for the worker"
        );
        assert_eq!(report["autosave_pending"], true);
        assert_eq!(report["autosaves"], 0);
        releaser.join().unwrap();
    }

    #[test]
    fn host_state_reads_missing_and_unreadable_as_equal() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert_eq!(HostState::read(dir), HostState::default());
        fs::write(dir.join(MOBILE_HOST_STATE), b"broken").unwrap();
        assert_eq!(HostState::read(dir), HostState::default());
        let state = HostState {
            exact: 3,
            progress: 4,
            run: 2,
            last_exit: Some(BACKGROUND_SAVED.into()),
        };
        fs::write(
            dir.join(MOBILE_HOST_STATE),
            serde_json::to_vec(&state.json()).unwrap(),
        )
        .unwrap();
        assert_eq!(HostState::read(dir), state);
        assert!(path_component("com.example.game") && path_component(&"a".repeat(64)));
        assert!(!path_component("..") && !path_component("a/b") && !path_component(""));
    }
}
