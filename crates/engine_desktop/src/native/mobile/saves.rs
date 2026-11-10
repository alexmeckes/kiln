//! Saves (H4, H7.7, H16; MH-07, EI-004 lite). The exact quick slot is restored at prepare and
//! written synchronously on every exit from ACTIVE and every 30 s of ACTIVE time. A slot that
//! exists but does not restore starts the handle in RECOVERY with the disk untouched; F4
//! `START_NEW` moves the slot records to `saves/backup-N/` (newest 3 kept).
use super::services::Services;
use crate::{Result, SaveStore, VerifiedPackage, native::PlayerRuntime};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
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

pub(crate) struct Saves {
    store: SaveStore,
    dir: PathBuf,
    app_id: String,
    loaded: bool,
    restored_tick: Option<u64>,
    recovery: bool,
    next_autosave_ms: u64,
    autosaves: u64,
    autosave_failures: u64,
    autosave_ms: Option<f64>,
    start_new: Option<(String, String)>,
}
impl Saves {
    pub fn open(data_dir: &Path, package: &VerifiedPackage) -> Result<Self> {
        let dir = data_dir.join("saves");
        Ok(Self {
            store: SaveStore::open(&dir, &package.config.app_id)?,
            dir,
            app_id: package.config.app_id.clone(),
            loaded: false,
            restored_tick: None,
            recovery: false,
            next_autosave_ms: AUTOSAVE_ACTIVE_MS,
            autosaves: 0,
            autosave_failures: 0,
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
    fn write_exact(&mut self, rt: &mut PlayerRuntime) -> Result<()> {
        rt.validate_full()?;
        rt.write_slot(&self.store, &self.app_id)
    }
    /// L4: the exact write on leaving ACTIVE; an error faults the session.
    pub fn on_exit_active(
        &mut self,
        rt: &mut PlayerRuntime,
        _services: &mut Services,
    ) -> Result<()> {
        self.write_exact(rt)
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
        _services: &mut Services,
    ) -> Result<()> {
        if active_ms < self.next_autosave_ms {
            return Ok(());
        }
        let started = Instant::now();
        match self.write_exact(rt) {
            Ok(()) => {
                self.autosaves += 1;
                self.autosave_ms = Some(started.elapsed().as_secs_f64() * 1000.);
            }
            Err(error) => {
                eprintln!("engine-mobile: autosave failed: {error}");
                self.autosave_failures += 1;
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
    pub fn report(&self) -> Value {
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
            "autosaves": self.autosaves,
            "autosave_failures": self.autosave_failures,
            "autosave_ms": self.autosave_ms,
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
        let store = SaveStore::open(&dir, "com.engine.test").unwrap();
        let mut saves = Saves {
            store,
            dir: dir.clone(),
            app_id: "com.engine.test".into(),
            loaded: false,
            restored_tick: None,
            recovery: false,
            next_autosave_ms: AUTOSAVE_ACTIVE_MS,
            autosaves: 0,
            autosave_failures: 0,
            autosave_ms: None,
            start_new: None,
        };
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
}
