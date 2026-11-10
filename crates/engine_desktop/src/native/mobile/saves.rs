//! Saves (H4, H7.7, H16; MH-07, EI-004 lite). The exact quick slot is restored at prepare and
//! written synchronously on every exit from ACTIVE; the 30 s ACTIVE-time autosave captures the
//! typed save on the engine thread and serializes and writes it on a save worker (the disk write
//! measured 45 ms p50 on the AVD, over the 4 ms engine-thread budget). A slot that
//! exists but does not restore starts the handle in RECOVERY with the disk untouched; F4
//! `START_NEW` moves the slot records to `saves/backup-N/` (newest 3 kept).
use super::services::Services;
use crate::{
    Result, SaveStore, VerifiedPackage,
    native::{PlayerRuntime, SlotSave},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{Sender, channel},
    },
    thread::JoinHandle,
    time::Instant,
};

/// Exact-slot autosave cadence in ticking ACTIVE time.
const AUTOSAVE_ACTIVE_MS: u64 = 30_000;
/// Backups kept by `start_new`.
const BACKUPS_KEPT: u64 = 3;

pub(crate) struct Restored {
    pub runtime: PlayerRuntime,
    pub loaded: bool,
    pub restored_checkpoint_hash: Option<String>,
    /// `Some(reason)` starts the handle in RECOVERY (restore matrix step 3).
    pub recovery: Option<String>,
}

/// Autosave outcomes the worker reports back; the engine thread reads them in `report()`.
#[derive(Default)]
struct AutosaveStats {
    done: u64,
    failures: u64,
    /// Serialize-and-write time of the last autosave, on the worker.
    write_ms: Option<f64>,
}

enum Job {
    Put(SlotSave),
    /// Answered once every earlier job has finished.
    Flush(Sender<()>),
    /// Test only: a write that does not finish until released.
    #[cfg(test)]
    Hold(std::sync::mpsc::Receiver<()>),
}

/// The save worker: executes autosave puts in order. The store publishes by temp file +
/// fsync + rename, so a reader sees the old record or the new one.
struct Worker {
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    fn spawn(store: Arc<SaveStore>, stats: Arc<Mutex<AutosaveStats>>) -> Self {
        let (jobs, inbox) = channel::<Job>();
        let thread = std::thread::Builder::new()
            .name("engine-save".into())
            .spawn(move || {
                for job in inbox {
                    match job {
                        Job::Put(save) => {
                            let started = Instant::now();
                            let result = save.into_put().and_then(|put| store.execute(put));
                            let mut stats = stats.lock().unwrap_or_else(|e| e.into_inner());
                            match result {
                                Ok(_) => {
                                    stats.done += 1;
                                    stats.write_ms = Some(started.elapsed().as_secs_f64() * 1000.);
                                }
                                Err(error) => {
                                    eprintln!("engine-mobile: autosave failed: {error}");
                                    stats.failures += 1;
                                }
                            }
                        }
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
            jobs: Some(jobs),
            thread: Some(thread),
        }
    }
    fn put(&self, save: SlotSave) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(Job::Put(save));
        }
    }
    fn flush(&self) {
        if let Some(jobs) = &self.jobs {
            let (reply, done) = channel();
            if jobs.send(Job::Flush(reply)).is_ok() {
                let _ = done.recv();
            }
        }
    }
}
impl Drop for Worker {
    /// Closing the channel lets the worker finish queued writes before it exits.
    fn drop(&mut self) {
        self.jobs.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) struct Saves {
    store: Arc<SaveStore>,
    worker: Worker,
    stats: Arc<Mutex<AutosaveStats>>,
    /// Autosave jobs sent; the worker has finished them all when done + failures reaches it.
    queued: u64,
    dir: PathBuf,
    app_id: String,
    loaded: bool,
    restored_tick: Option<u64>,
    recovery: bool,
    next_autosave_ms: u64,
    /// Engine-thread cost of the last autosave (validate, capture, enqueue).
    autosave_ms: Option<f64>,
    start_new: Option<(String, String)>,
}
impl Saves {
    pub fn open(data_dir: &Path, package: &VerifiedPackage) -> Result<Self> {
        let dir = data_dir.join("saves");
        Self::with_store(dir, package.config.app_id.clone())
    }
    /// The worker starts here, at prepare, so no frame pays for the thread spawn.
    fn with_store(dir: PathBuf, app_id: String) -> Result<Self> {
        let store = Arc::new(SaveStore::open(&dir, &app_id)?);
        let stats = Arc::<Mutex<AutosaveStats>>::default();
        Ok(Self {
            worker: Worker::spawn(store.clone(), stats.clone()),
            store,
            stats,
            queued: 0,
            dir,
            app_id,
            loaded: false,
            restored_tick: None,
            recovery: false,
            next_autosave_ms: AUTOSAVE_ACTIVE_MS,
            autosave_ms: None,
            start_new: None,
        })
    }
    pub fn restore(&mut self, fresh: PlayerRuntime) -> Result<Restored> {
        // Step 3: an error here means a record exists but does not restore (corrupt,
        // incompatible or unreadable). Nothing on disk is touched.
        let saved = match fresh.restore_slot(&self.store, &self.app_id) {
            Ok(saved) => saved,
            Err(error) => {
                self.recovery = true;
                return Ok(Restored {
                    runtime: fresh,
                    loaded: false,
                    restored_checkpoint_hash: None,
                    recovery: Some(error),
                });
            }
        };
        self.loaded = saved.is_some();
        let runtime = saved.unwrap_or(fresh);
        self.restored_tick = self.loaded.then(|| runtime.engine().tick());
        let restored_checkpoint_hash = self
            .loaded
            .then(|| engine_core::canonical_hash(&runtime.engine().checkpoint()?))
            .transpose()?;
        Ok(Restored {
            runtime,
            loaded: self.loaded,
            restored_checkpoint_hash,
            recovery: None,
        })
    }
    /// The one exact write path. F7: the world is fully validated first, so a save is never
    /// written from, and never silently skipped over, a world complete validation rejects.
    /// `Sync` flushes the worker and writes here; `Background` captures the save and hands
    /// the serialize and write to the save worker.
    fn write_exact(
        &mut self,
        rt: &mut PlayerRuntime,
        mode: WriteMode,
        services: &mut Services,
    ) -> Result<()> {
        rt.validate_full()?;
        match mode {
            WriteMode::Sync => {
                // An earlier autosave must land first so it cannot overwrite this newer record.
                self.flush();
                rt.write_slot(&self.store, &self.app_id)?;
            }
            WriteMode::Background => {
                let save = rt.slot_save(&self.app_id)?;
                self.worker.put(save);
                self.queued += 1;
            }
        }
        services.write_journal();
        Ok(())
    }
    /// Wait for every queued autosave write.
    fn flush(&self) {
        self.worker.flush();
    }
    fn autosave_in_flight(&self) -> bool {
        let stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.done + stats.failures < self.queued
    }
    /// L4: the exact write on leaving ACTIVE; an error faults the session.
    pub fn on_exit_active(
        &mut self,
        rt: &mut PlayerRuntime,
        services: &mut Services,
    ) -> Result<()> {
        self.write_exact(rt, WriteMode::Sync, services)
    }
    pub fn poll(&mut self, _services: &mut Services) -> Result<()> {
        Ok(())
    }
    pub fn after_tick(&mut self, _rt: &PlayerRuntime, _services: &mut Services) -> Result<()> {
        Ok(())
    }
    /// H16: every 30 s of ACTIVE time. A write error is not a fault; the next interval retries.
    pub fn autosave_due(
        &mut self,
        active_ms: u64,
        rt: &mut PlayerRuntime,
        services: &mut Services,
    ) -> Result<()> {
        if active_ms < self.next_autosave_ms {
            return Ok(());
        }
        // A write still running is not stacked: retry on the next call.
        if self.autosave_in_flight() {
            return Ok(());
        }
        let started = Instant::now();
        match self.write_exact(rt, WriteMode::Background, services) {
            Ok(()) => self.autosave_ms = Some(started.elapsed().as_secs_f64() * 1000.),
            Err(error) => {
                eprintln!("engine-mobile: autosave failed: {error}");
                self.stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .failures += 1;
                self.queued += 1;
            }
        }
        self.next_autosave_ms = active_ms + AUTOSAVE_ACTIVE_MS;
        Ok(())
    }
    pub fn in_flight(&self) -> bool {
        false
    }
    pub fn recover(&mut self, _action: u32, _dir: Option<&Path>) -> Result<Option<PlayerRuntime>> {
        Err("recovery_unsupported".into())
    }
    /// F4 `START_NEW`: move every slot record into `saves/backup-N/`, keep the newest 3
    /// backups and return `backup-N`. A failed move returns `Err` and deletes nothing.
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
        self.next_autosave_ms = AUTOSAVE_ACTIVE_MS;
        self.loaded = false;
        self.recovery = false;
        self.restored_tick = None;
        self.start_new = Some((name.clone(), reason.to_owned()));
        Ok(name)
    }
    /// Never waits for the worker: the report is written on the engine thread every 30 frames.
    pub fn report(&self) -> Value {
        let pending = self.autosave_in_flight();
        let stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        let path = if self.start_new.is_some() {
            "start_new"
        } else if self.recovery {
            "recovery"
        } else if self.loaded {
            "exact"
        } else {
            "fresh"
        };
        json!({
            "path": path,
            "restored_tick": self.restored_tick,
            "autosaves": stats.done,
            "autosave_failures": stats.failures,
            "autosave_ms": self.autosave_ms,
            "autosave_write_ms": stats.write_ms,
            "autosave_pending": pending,
            "start_new": self.start_new.as_ref().map(|(backup, reason)| json!({"backup": backup, "reason": reason})),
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

/// How `write_exact` performs the slot write.
enum WriteMode {
    Sync,
    Background,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backups_keep_newest_three() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("saves");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".lock"), b"lock").unwrap();
        fs::write(dir.join("input-x.settings"), b"settings").unwrap();
        let mut saves = Saves::with_store(dir.clone(), "com.engine.test".into()).unwrap();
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
        let mut saves = Saves::with_store(dir, "com.engine.test".into()).unwrap();
        let (release, hold) = channel();
        let jobs = saves.worker.jobs.as_ref().unwrap();
        jobs.send(Job::Hold(hold)).unwrap();
        saves.queued += 1;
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
}
