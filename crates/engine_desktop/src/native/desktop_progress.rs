//! Durable progress of the native desktop player: the launch restore and `host.save_progress`
//! (`docs/guides/native-player.md`, "Durable progress").
//!
//! One rule protects the record on disk: a run replaces freely only the `auto` record it
//! started from or wrote itself. Any other one (rejected at launch, skipped by a fresh start,
//! newer than an exact save that was loaded, written by another process) is put aside before
//! it is replaced. A game without a `ProgressContract` reads and writes nothing here.
use super::{
    Options, PlayerRuntime, data_dir,
    progress_slots::{AUTO, PREVIOUS, Revision, progress_item, progress_slot_id, read_progress},
};
use crate::{
    Result, SaveStore, VerifiedPackage,
    storage::{KeptRecord, ProgressGuard, ProgressWrite},
};
use engine_runtime::progress::{self, ProgressSave};
use serde::Serialize;

/// Kept records the report names; `kept` counts all of them.
const REPORTED_KEPT: usize = 8;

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
    /// Whether this run writes the slots.
    stores: bool,
    requests: u64,
    writes: u64,
    unchanged: u64,
    /// Captured but not stored, because the run touches no slots.
    not_stored: u64,
    /// A request still waiting for a world transition when the run ended.
    waiting: bool,
    kept: u64,
    kept_files: Vec<String>,
}
#[derive(Debug, Serialize)]
struct Fallback {
    slot: &'static str,
    reason: String,
}

pub(crate) struct DesktopProgress {
    /// `None`: the game registers no contract.
    game_id: Option<String>,
    app_id: String,
    access: Access,
    /// The `auto` revision this run started from or wrote.
    own: Option<String>,
    /// A `previous` revision this run knows to be restorable.
    known_previous: Option<String>,
    /// The record a fresh entry of this run starts with, for a scene hot reload.
    record: Option<ProgressSave>,
    /// The label of a requested save that has not run yet.
    requested: Option<String>,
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
        let mut this = Self {
            report: Report {
                game_id: game_id.clone().unwrap_or_default(),
                start: "not_requested",
                seed: fresh.engine().seed(),
                stores: access != Access::Detached,
                ..Report::default()
            },
            game_id,
            app_id,
            access,
            own: None,
            known_previous: None,
            record: None,
            requested: None,
        };
        let Some(game_id) = this.game_id.clone().filter(|_| access != Access::Detached) else {
            return Ok((fresh, this));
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
                // Left in its slot it would fail every other save of the store.
                match store.put_aside_unreadable(&id) {
                    Ok(kept) => this.note_kept(kept),
                    Err(error) => {
                        eprintln!("Progress: the unreadable {slot} slot stays in place: {error}")
                    }
                }
            }
            (slot, read)
        });
        if access == Access::Fresh {
            return Ok((fresh, this));
        }
        this.report.start = "empty";
        for (slot, read) in reads {
            let outcome = match (read.save, read.error) {
                (Some((_, save)), _) => PlayerRuntime::from_progress(package, save.clone())
                    .and_then(|(mut runtime, preparation)| {
                        admit(&mut runtime)?;
                        Ok((runtime, preparation, save))
                    }),
                (None, Some(error)) => Err(error),
                (None, None) => continue,
            };
            match outcome {
                Ok((runtime, preparation, save)) => {
                    eprintln!("Progress: restored from the {slot} slot");
                    if let Some(Revision::Known(revision)) = read.revision {
                        if slot == AUTO {
                            this.own = revision;
                        } else {
                            this.known_previous = revision;
                        }
                    }
                    this.record = Some(save);
                    this.report = Report {
                        start: "restored",
                        restored_from: Some(slot),
                        preparation_hash: Some(preparation.preparation_hash),
                        source_schema_version: Some(preparation.source_schema_version),
                        target_schema_version: Some(preparation.target_schema_version),
                        seed: runtime.engine().seed(),
                        ..this.report
                    };
                    return Ok((runtime, this));
                }
                Err(error) => {
                    let reason = plain(&error);
                    eprintln!("Progress: the {slot} slot was not restored: {reason}");
                    this.report.start = "rejected";
                    this.report.fallbacks.push(Fallback { slot, reason });
                }
            }
        }
        if this.report.start == "rejected" {
            eprintln!("Progress: no slot could be restored; starting fresh");
        }
        Ok((fresh, this))
    }

    /// The state of a game without a contract.
    #[cfg(test)]
    pub(super) fn for_test(app_id: &str) -> Self {
        Self {
            game_id: None,
            app_id: app_id.into(),
            access: Access::Detached,
            own: None,
            known_previous: None,
            record: None,
            requested: None,
            report: Report::default(),
        }
    }

    /// A game's `host.save_progress`. Requests of one tick, and those waiting for a world
    /// transition, become one save.
    pub(super) fn request(&mut self, label: String) {
        self.report.requests = self.report.requests.saturating_add(1);
        self.requested = Some(label);
    }

    /// Run the requested save, if any, once the world has no pending transition. `Some(Ok(true))`
    /// means a record was written.
    pub(super) fn save_if_requested(
        &mut self,
        runtime: &PlayerRuntime,
        store: &SaveStore,
    ) -> Option<Result<bool>> {
        self.requested.as_ref()?;
        if !runtime.progress_settled() {
            return None;
        }
        let label = self.requested.take()?;
        Some(
            self.save(runtime, store, &label)
                .map_err(|error| format!("Progress was not saved: {}", plain(&error))),
        )
    }

    fn save(&mut self, runtime: &PlayerRuntime, store: &SaveStore, label: &str) -> Result<bool> {
        // Refuses a co-op session and a game without a contract, and validates the world.
        let save = runtime.capture_progress(label)?;
        if self.access == Access::Detached {
            self.report.not_stored += 1;
            return Ok(false);
        }
        let json = serde_json::to_string(&save).map_err(|e| e.to_string())?;
        let updated_at = format!("tick-{}", runtime.engine().tick());
        let item = progress_item(&self.app_id, AUTO, &save, &json, updated_at);
        let record = domain_hash(&save)?;
        let known_previous = self.known_previous.as_deref();
        let written = store.write_progress(
            item,
            ProgressGuard {
                own: self.own.as_deref(),
                unchanged: &|json| holds(json, &record),
                restorable: &|json| {
                    known_previous == Some(crate::digest(json.as_bytes()).as_str())
                        || ProgressSave::from_json(json)
                            .is_ok_and(|previous| progress::prepare(previous).is_ok())
                },
            },
        )?;
        self.record = Some(save);
        match written {
            ProgressWrite::Unchanged { revision } => {
                self.own = Some(revision);
                self.report.unchanged += 1;
                Ok(false)
            }
            ProgressWrite::Written { revision, kept } => {
                // The former `auto` is `previous` now, if this run owned it.
                self.known_previous = self.own.replace(revision).or(self.known_previous.take());
                self.report.writes += 1;
                for record in kept {
                    self.note_kept(Some(record));
                }
                Ok(true)
            }
        }
    }

    /// The runtime was replaced by an exact load or a scene reload. When the record it holds is
    /// not the one on disk, the next save must not treat that one as its own.
    pub(super) fn runtime_replaced(&mut self, runtime: &PlayerRuntime, store: &SaveStore) {
        self.requested = None;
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
        self.record = held;
    }

    /// The record a scene hot reload enters with: what a relaunch would restore.
    pub(super) fn record(&self) -> Option<ProgressSave> {
        self.record.clone()
    }

    /// The run ended: a save still waiting for a transition runs now, or is reported.
    pub(super) fn finish(&mut self, runtime: &PlayerRuntime, store: &SaveStore) -> Result<bool> {
        let saved = self.save_if_requested(runtime, store).transpose()?;
        self.report.waiting = self.requested.is_some();
        if self.report.waiting {
            return Err("Progress was not saved: a world transition was still pending".into());
        }
        Ok(saved.unwrap_or(false))
    }

    /// `null` for a game without a contract.
    pub(super) fn report(&self) -> serde_json::Value {
        self.game_id
            .as_ref()
            .and_then(|_| serde_json::to_value(&self.report).ok())
            .unwrap_or_default()
    }

    fn note_kept(&mut self, kept: Option<KeptRecord>) {
        let Some(KeptRecord { file, dropped }) = kept else {
            return;
        };
        eprintln!("Progress: a record this run did not start from is kept as {file}");
        if dropped > 0 {
            eprintln!("Progress: removed {dropped} of the oldest kept records");
        }
        self.report.kept += 1;
        if self.report.kept_files.len() == REPORTED_KEPT {
            self.report.kept_files.remove(0);
        }
        self.report.kept_files.push(file);
    }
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
