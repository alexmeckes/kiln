//! The desktop player's durable progress write: `auto`, the former `auto` as `previous`, and
//! the records this run may not overwrite put aside first, all under one store lock.
use super::{
    MAX_RECORD_BYTES, MAX_SLOTS, SaveStore, is_revision, read_regular, reject_symlinks,
    sync_directory,
};
use crate::{Result, digest};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// Records put aside live in `<data_dir>/progress-kept/<app_id>/`, for each reason the first
/// one and the seven newest.
const KEPT_DIR: &str = "progress-kept";
const MAX_KEPT: usize = 8;
/// Kept because this build cannot restore it.
pub(crate) const UNRESTORABLE: &str = "unrestorable";

/// What the caller knows about the records on disk.
pub(crate) struct ProgressGuard<'a> {
    /// The `auto` revision this run started from or wrote. Any other `auto` is put aside
    /// before it is replaced.
    pub own: Option<&'a str>,
    /// Whether an `auto` envelope already holds the domain data of the new one.
    pub unchanged: &'a dyn Fn(&str) -> bool,
    /// Why an envelope must be put aside even where a rotation would replace it: `None` for
    /// one that could be restored.
    pub hold: &'a dyn Fn(&str) -> Option<&'static str>,
    /// Why an `auto` that could be restored is not this run's own.
    pub stranger: &'static str,
    /// Move a slot file that cannot be opened aside instead of failing: an earlier attempt
    /// already waited for a passing cause.
    pub move_unopened: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProgressWrite {
    /// `auto` already holds this data; nothing was written.
    Unchanged { revision: String },
    Written {
        revision: String,
        kept: Vec<KeptRecord>,
    },
}

/// One record moved or copied out of a slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeptRecord {
    /// Its path below the data directory.
    pub file: String,
    pub reason: &'static str,
    /// The slot held no record this store can read, and its file was moved.
    pub moved: bool,
    /// Older kept records removed to stay within the bound.
    pub dropped: usize,
}

enum OnDisk {
    Missing,
    /// Also a newer engine's record, whose envelope no caller can read.
    Record(Value),
    Unreadable,
}
impl OnDisk {
    fn envelope(&self) -> Option<&str> {
        match self {
            Self::Record(item) => item["json"].as_str(),
            _ => None,
        }
    }
}

impl SaveStore {
    /// Write a progress `auto` record. The `auto` this run owns becomes `previous`. An `auto`
    /// it does not own, and a `previous` nothing can restore, are put aside before they are
    /// replaced; if that fails, nothing is replaced.
    pub(crate) fn write_progress(
        &self,
        item: Value,
        guard: ProgressGuard<'_>,
    ) -> Result<ProgressWrite> {
        let _lock = self.lock_store()?;
        self.validate_item(&item)?;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let (id, revision) = (text(&item["id"]), text(&item["revision"]));
        let previous_id = id
            .strip_suffix(":auto")
            .filter(|_| item["format"] == "engine-progress-save")
            .map(|namespace| format!("{namespace}:previous"))
            .ok_or("Progress writes require the progress auto slot")?;
        let (auto_path, previous_path) = (self.slot_path(&id)?, self.slot_path(&previous_id)?);
        let read = |path: &Path, id: &str| match self.on_disk(path, id) {
            Err(_) if guard.move_unopened => Ok(OnDisk::Unreadable),
            found => found,
        };
        let auto = read(&auto_path, &id)?;
        let on_disk = match &auto {
            OnDisk::Record(record) => Some(text(&record["revision"])),
            _ => None,
        };
        if let Some(revision) = &on_disk
            && auto.envelope().is_some_and(guard.unchanged)
        {
            return Ok(ProgressWrite::Unchanged {
                revision: revision.clone(),
            });
        }
        let rotated = match &auto {
            OnDisk::Record(record) if on_disk.as_deref() == guard.own => {
                let mut record = record.clone();
                record["id"] = json!(previous_id);
                record["slot"] = json!("previous");
                Some(record)
            }
            _ => None,
        };
        let previous = read(&previous_path, &previous_id)?;
        let new_slots = usize::from(matches!(auto, OnDisk::Missing))
            + usize::from(rotated.is_some() && matches!(previous, OnDisk::Missing));
        if new_slots > 0 && self.slot_files()? + new_slots > MAX_SLOTS {
            return Err(format!(
                "Application save store is limited to {MAX_SLOTS} slots"
            ));
        }
        let mut kept = Vec::new();
        if let Some(rotated) = rotated {
            let hold = match &previous {
                OnDisk::Missing => None,
                OnDisk::Record(_) => previous.envelope().and_then(guard.hold),
                OnDisk::Unreadable => Some(UNRESTORABLE),
            };
            if let Some(reason) = hold {
                kept.push(self.put_aside(&previous_path, "previous", reason, &previous)?);
            }
            self.publish(&previous_path, &rotated)?;
        } else if !matches!(auto, OnDisk::Missing) {
            let reason = match auto.envelope() {
                Some(json) => (guard.hold)(json).unwrap_or(guard.stranger),
                None => UNRESTORABLE,
            };
            kept.push(self.put_aside(&auto_path, "auto", reason, &auto)?);
        }
        self.publish(&auto_path, &item)?;
        Ok(ProgressWrite::Written { revision, kept })
    }

    /// Move a progress slot file that holds no record out of the way: left in place it would
    /// fail every later save, since a put checks the whole store. An intact record stays where
    /// it is even if this build cannot restore it, and so does a file that could not be opened:
    /// that is an error, and its cause may pass.
    pub(crate) fn put_aside_unreadable(&self, id: &str) -> Result<Option<KeptRecord>> {
        let _lock = self.lock_store()?;
        let path = self.slot_path(id)?;
        match self.on_disk(&path, id)? {
            unreadable @ OnDisk::Unreadable => {
                let slot = id.rsplit(':').next().unwrap_or("slot");
                self.put_aside(&path, slot, UNRESTORABLE, &unreadable)
                    .map(Some)
            }
            _ => Ok(None),
        }
    }

    /// `Err` when the file could not be opened or read, which says nothing about its content.
    fn on_disk(&self, path: &Path, id: &str) -> Result<OnDisk> {
        let found = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(OnDisk::Missing),
            found => found.map_err(|e| e.to_string())?,
        };
        if !found.is_file() || found.len() > MAX_RECORD_BYTES {
            return Ok(OnDisk::Unreadable);
        }
        let bytes = read_regular(path, MAX_RECORD_BYTES)?;
        Ok(self
            .parse_item(&bytes, path, Some(id), true)
            .map_or(OnDisk::Unreadable, OnDisk::Record))
    }

    /// Slot files by name only: a record of another slot that cannot be read must not stop a
    /// progress write.
    fn slot_files(&self) -> Result<usize> {
        let mut count = 0;
        for entry in fs::read_dir(&self.root).map_err(|e| e.to_string())? {
            let name = entry.map_err(|e| e.to_string())?.file_name();
            count += usize::from(name.to_str().is_some_and(|name| {
                name.len() == 69 && name.ends_with(".json") && is_revision(&name[..64])
            }));
        }
        Ok(count)
    }

    fn kept_directory(&self) -> Result<(PathBuf, &str)> {
        let app_id = self
            .prefix
            .strip_prefix("desktop:")
            .and_then(|rest| rest.strip_suffix(':'))
            .ok_or("Invalid save store identity")?;
        Ok((self.root.join(KEPT_DIR).join(app_id), app_id))
    }

    /// Named `000001-auto-REASON.json`, so the order needs no clock. An unreadable file is
    /// moved; a record is copied, so its slot is never empty before the replacement lands.
    /// Bytes that are already kept are not kept twice.
    fn put_aside(
        &self,
        path: &Path,
        slot: &str,
        reason: &'static str,
        found: &OnDisk,
    ) -> Result<KeptRecord> {
        let (directory, app_id) = self.kept_directory()?;
        for part in [self.root.join(KEPT_DIR), directory.clone()] {
            if fs::symlink_metadata(&part).is_err() {
                fs::create_dir(&part).map_err(|e| e.to_string())?;
            }
            reject_symlinks(&part)?;
        }
        let kept = kept_records(&directory)?;
        let next = kept.last().map_or(1, |last| last.number.saturating_add(1));
        let same = kept.iter().find(|kept| same_bytes(path, &kept.path));
        let target = same.map_or_else(
            || directory.join(format!("{next:06}-{slot}-{reason}.json")),
            |same| same.path.clone(),
        );
        if matches!(found, OnDisk::Unreadable) {
            fs::rename(path, &target).map_err(|e| e.to_string())?;
            sync_directory(&self.root)?;
        } else if same.is_none() {
            let mut source = fs::File::open(path).map_err(|e| e.to_string())?;
            let mut temporary =
                tempfile::NamedTempFile::new_in(&directory).map_err(|e| e.to_string())?;
            std::io::copy(&mut source, temporary.as_file_mut()).map_err(|e| e.to_string())?;
            temporary.as_file().sync_all().map_err(|e| e.to_string())?;
            temporary
                .persist(&target)
                .map_err(|e| e.error.to_string())?;
        }
        // The first record of a reason is the one a series of incidents began with.
        let alike: Vec<_> = kept.iter().filter(|kept| kept.reason == reason).collect();
        let excess = (alike.len() + usize::from(same.is_none())).saturating_sub(MAX_KEPT);
        for old in alike.iter().skip(1).take(excess) {
            fs::remove_file(&old.path).map_err(|e| e.to_string())?;
        }
        sync_directory(&directory)?;
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        Ok(KeptRecord {
            file: format!("{KEPT_DIR}/{app_id}/{name}"),
            reason,
            moved: matches!(found, OnDisk::Unreadable),
            dropped: excess,
        })
    }

    /// The progress envelope of a kept record, by its file name.
    pub(crate) fn kept_progress(&self, name: &str) -> Result<String> {
        kept_name(name).ok_or("Not the file name of a kept record")?;
        let _lock = self.lock_store()?;
        let bytes = read_regular(&self.kept_directory()?.0.join(name), MAX_RECORD_BYTES)?;
        let item: Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("The file holds no record: {e}"))?;
        item["json"]
            .as_str()
            .map(str::to_owned)
            .ok_or("The file holds no record".into())
    }

    fn launch_marks_path(&self) -> PathBuf {
        self.root.join(format!(
            "progress-{}.launches",
            digest(self.prefix.as_bytes())
        ))
    }

    /// How often in a row a launch of `build` with each record did not get past its first
    /// ticks, by revision. Missing, damaged or another build's marks are no marks.
    pub(crate) fn launch_marks(&self, build: &str) -> BTreeMap<String, u32> {
        read_regular(&self.launch_marks_path(), 4096)
            .ok()
            .and_then(|bytes| {
                serde_json::from_slice::<(String, BTreeMap<String, u32>)>(&bytes).ok()
            })
            .filter(|(of, _)| of == build)
            .map(|(_, marks)| marks)
            .unwrap_or_default()
    }

    pub(crate) fn put_launch_marks(
        &self,
        build: &str,
        marks: &BTreeMap<String, u32>,
    ) -> Result<()> {
        let _lock = self.lock_store()?;
        let path = self.launch_marks_path();
        if marks.is_empty() {
            return match fs::remove_file(path) {
                Err(error) if error.kind() != ErrorKind::NotFound => Err(error.to_string()),
                _ => Ok(()),
            };
        }
        let mut temporary =
            tempfile::NamedTempFile::new_in(&self.root).map_err(|e| e.to_string())?;
        serde_json::to_writer(temporary.as_file_mut(), &(build, marks))
            .map_err(|e| e.to_string())?;
        temporary.persist(path).map_err(|e| e.error.to_string())?;
        Ok(())
    }
}

struct Kept {
    number: u64,
    reason: String,
    path: PathBuf,
}

/// The number and reason in a kept record's file name; `None` for any other name.
pub(crate) fn kept_name(name: &str) -> Option<(u64, &str)> {
    let (number, rest) = name.strip_suffix(".json")?.split_once('-')?;
    let (slot, reason) = rest.split_once('-')?;
    let plain = |text: &str, allowed: fn(&u8) -> bool| {
        !text.is_empty() && text.len() <= 20 && text.as_bytes().iter().all(allowed)
    };
    (plain(number, u8::is_ascii_digit)
        && matches!(slot, "auto" | "previous")
        && plain(reason, |b| b.is_ascii_lowercase() || *b == b'-'))
    .then_some((number.parse().ok()?, reason))
}

/// The kept records of one application in order. Any other file there is left alone.
fn kept_records(directory: &Path) -> Result<Vec<Kept>> {
    let mut records = Vec::new();
    for entry in fs::read_dir(directory).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if let Some((number, reason)) = entry.file_name().to_str().and_then(kept_name) {
            records.push(Kept {
                number,
                reason: reason.to_owned(),
                path: entry.path(),
            });
        }
    }
    records.sort_unstable_by_key(|kept| kept.number);
    Ok(records)
}

fn same_bytes(left: &Path, right: &Path) -> bool {
    let size = |path| fs::symlink_metadata(path).map(|found| found.len()).ok();
    size(left) == size(right)
        && matches!((fs::read(left), fs::read(right)), (Ok(left), Ok(right)) if left == right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StorageRequest, digest};

    const APP: &str = "com.example.game";
    const AUTO: &str = "desktop:com.example.game:progress:com.example.quest:auto";
    const PREVIOUS: &str = "desktop:com.example.game:progress:com.example.quest:previous";

    fn store() -> (tempfile::TempDir, SaveStore) {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("saves");
        let store = SaveStore::open(&root, APP).unwrap();
        (temp, store)
    }
    fn item(score: u32) -> Value {
        let save = json!({"format":"engine-progress-save","version":1,"game_id":"com.example.quest",
            "schema_version":1,"label":"progress","data":{"score":score},"seed":1,
            "provenance":{"application_identity":null,"catalog_hash":"a".repeat(64)},"checksum":"b".repeat(64)}).to_string();
        json!({"id":AUTO,"slot":"auto","label":"progress","format":"engine-progress-save",
            "game_id":"com.example.quest","schema_version":1,"revision":digest(save.as_bytes()),
            "updated_at":"tick-1","json":save})
    }
    fn write(store: &SaveStore, score: u32, own: Option<&str>) -> Result<ProgressWrite> {
        write_as(store, score, own, "replaced")
    }
    fn write_as(
        store: &SaveStore,
        score: u32,
        own: Option<&str>,
        stranger: &'static str,
    ) -> Result<ProgressWrite> {
        store.write_progress(
            item(score),
            ProgressGuard {
                own,
                unchanged: &|json| json.contains(&format!("\"score\":{score}}}")),
                hold: &|json| json.contains("\"score\":666}").then_some(UNRESTORABLE),
                stranger,
                move_unopened: false,
            },
        )
    }
    fn written(result: Result<ProgressWrite>) -> (String, Vec<KeptRecord>) {
        match result.unwrap() {
            ProgressWrite::Written { revision, kept } => (revision, kept),
            other => panic!("expected a write, found {other:?}"),
        }
    }
    fn score(store: &SaveStore, id: &str) -> Option<u64> {
        let item = store
            .execute(StorageRequest::Get { id: id.into() })
            .unwrap();
        let save: Value = serde_json::from_str(item["json"].as_str()?).unwrap();
        save["data"]["score"].as_u64()
    }

    #[test]
    fn owned_auto_rotates_and_equal_data_writes_nothing() {
        let (_temp, store) = store();
        let (first, kept) = written(write(&store, 1, None));
        assert!(kept.is_empty());
        assert_eq!(
            (score(&store, AUTO), score(&store, PREVIOUS)),
            (Some(1), None)
        );
        assert_eq!(
            write(&store, 1, Some(&first)).unwrap(),
            ProgressWrite::Unchanged {
                revision: first.clone()
            }
        );
        assert_eq!(score(&store, PREVIOUS), None);
        let (second, kept) = written(write(&store, 2, Some(&first)));
        assert!(kept.is_empty());
        written(write(&store, 3, Some(&second)));
        assert_eq!(
            (score(&store, AUTO), score(&store, PREVIOUS)),
            (Some(3), Some(2))
        );
        assert!(!store.root.join(KEPT_DIR).exists());
    }

    #[test]
    fn an_auto_this_run_does_not_own_is_kept_and_previous_stays() {
        let (_temp, store) = store();
        let (first, _) = written(write(&store, 1, None));
        written(write(&store, 5, Some(&first)));
        let newer = fs::read(store.slot_path(AUTO).unwrap()).unwrap();
        // Neither an unknown record nor one another process replaced is overwritten in place.
        for own in [None, Some(first.as_str())] {
            let before = kept_count(&store);
            let (_, kept) = written(write(&store, 7 + before as u32, own));
            assert_eq!(kept.len(), 1);
            assert_eq!(kept_count(&store), before + 1);
        }
        assert_eq!(
            fs::read(
                store
                    .root
                    .join("progress-kept/com.example.game/000001-auto-replaced.json")
            )
            .unwrap(),
            newer
        );
        assert_eq!(score(&store, PREVIOUS), Some(1));
    }
    fn kept_count(store: &SaveStore) -> usize {
        fs::read_dir(store.root.join(KEPT_DIR).join(APP)).map_or(0, Iterator::count)
    }

    #[test]
    fn unreadable_slots_are_moved_and_a_previous_nothing_restores_is_kept() {
        let (_temp, store) = store();
        assert_eq!(store.put_aside_unreadable(AUTO).unwrap(), None);
        let auto_path = store.slot_path(AUTO).unwrap();
        fs::write(&auto_path, b"torn").unwrap();
        // An unreadable slot blocks an ordinary put until it is moved.
        let checkpoint = crate::storage::test_item("desktop:com.example.game:scene:quick", 9);
        let put = || {
            store.execute(StorageRequest::Put {
                item: checkpoint.clone(),
                expected_revision: Default::default(),
            })
        };
        assert!(put().is_err());
        let kept = store.put_aside_unreadable(AUTO).unwrap().unwrap();
        assert_eq!(fs::read(store.root.join(&kept.file)).unwrap(), b"torn");
        assert!(!auto_path.exists());
        put().unwrap();

        let (bad, _) = written(write(&store, 666, None));
        let (next, _) = written(write(&store, 1, Some(&bad)));
        assert_eq!(score(&store, PREVIOUS), Some(666));
        let (_, kept) = written(write(&store, 2, Some(&next)));
        assert!(kept[0].file.ends_with("-previous-unrestorable.json"));
        assert_eq!(score(&store, PREVIOUS), Some(1));
        // Another slot that cannot be read does not stop a progress write.
        fs::write(store.root.join(format!("{}.json", "c".repeat(64))), b"torn").unwrap();
        written(write(&store, 3, None));
    }

    #[test]
    fn kept_records_are_bounded_and_the_slot_budget_holds() {
        let (_temp, store) = store();
        for round in 0..12 {
            written(write(&store, round, None));
        }
        let directory = store.root.join(KEPT_DIR).join(APP);
        fs::write(directory.join("notes.txt"), b"not a record").unwrap();
        let (_, kept) = written(write(&store, 40, None));
        assert_eq!(kept[0].dropped, 1);
        let numbers = || -> Vec<_> {
            let records = kept_records(&directory).unwrap();
            records.iter().map(|kept| kept.number).collect()
        };
        // The first one, where the series began, and the seven newest.
        assert_eq!(numbers(), [1, 6, 7, 8, 9, 10, 11, 12]);
        assert!(directory.join("notes.txt").exists());
        // Each reason has its own bound: a common one cannot push out a rare one.
        for round in 50..70 {
            written(write_as(&store, round, None, "startup"));
        }
        assert_eq!(numbers().len(), 16);
        assert!(numbers().starts_with(&[1, 6, 7, 8, 9, 10, 11, 12, 13]));

        let (_temp, full) = self::store();
        for slot in 0..MAX_SLOTS {
            let id = format!("desktop:com.example.game:scene:slot-{slot}");
            full.execute(StorageRequest::Put {
                item: crate::storage::test_item(&id, 1),
                expected_revision: Default::default(),
            })
            .unwrap();
        }
        assert!(write(&full, 1, None).unwrap_err().contains("64 slots"));
        assert_eq!(score(&full, AUTO), None);
    }

    #[test]
    fn the_same_bytes_are_kept_once() {
        let (_temp, store) = store();
        written(write(&store, 1, None));
        let first = fs::read(store.slot_path(AUTO).unwrap()).unwrap();
        // A write that fails after the copy, repeated: `auto` cannot be replaced.
        for _ in 0..12 {
            let (_, kept) = written(write(&store, 2, None));
            assert_eq!((kept.len(), kept[0].dropped), (1, 0));
            fs::write(store.slot_path(AUTO).unwrap(), &first).unwrap();
        }
        assert_eq!(kept_count(&store), 1);
        // A damaged file with known bytes leaves the slot too.
        for _ in 0..3 {
            fs::write(store.slot_path(AUTO).unwrap(), b"torn").unwrap();
            assert!(store.put_aside_unreadable(AUTO).unwrap().unwrap().moved);
            assert!(!store.slot_path(AUTO).unwrap().exists());
        }
        assert_eq!(kept_count(&store), 2);
    }

    #[test]
    fn launch_marks_belong_to_one_build_and_leave_no_empty_file() {
        let (_temp, store) = store();
        let marks = BTreeMap::from([("a".repeat(64), 2)]);
        assert!(store.launch_marks("one").is_empty());
        store.put_launch_marks("one", &BTreeMap::new()).unwrap();
        store.put_launch_marks("one", &marks).unwrap();
        assert_eq!(store.launch_marks("one"), marks);
        assert!(store.launch_marks("two").is_empty());
        // They are no save slot.
        assert_eq!(store.execute(StorageRequest::GetAll).unwrap(), json!([]));
        store.put_launch_marks("one", &BTreeMap::new()).unwrap();
        assert!(!store.launch_marks_path().exists());
    }
}
