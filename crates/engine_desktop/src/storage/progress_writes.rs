//! The desktop player's durable progress write: `auto`, the former `auto` as `previous`, and
//! the records this run may not overwrite put aside first, all under one store lock.
use super::{MAX_SLOTS, SaveStore, is_revision, reject_symlinks, sync_directory};
use crate::Result;
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// Records put aside live in `<data_dir>/progress-kept/<app_id>/`, the newest eight.
const KEPT_DIR: &str = "progress-kept";
const MAX_KEPT: usize = 8;

/// What the caller knows about the records on disk.
pub(crate) struct ProgressGuard<'a> {
    /// The `auto` revision this run started from or wrote. Any other `auto` is put aside
    /// before it is replaced.
    pub own: Option<&'a str>,
    /// Whether an `auto` envelope already holds the domain data of the new one.
    pub unchanged: &'a dyn Fn(&str) -> bool,
    /// Whether a `previous` envelope could be restored: only then may a rotation replace it.
    pub restorable: &'a dyn Fn(&str) -> bool,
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

/// One record moved or copied out of a slot, by its path below the data directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeptRecord {
    pub file: String,
    /// Older kept records removed to stay within the bound.
    pub dropped: usize,
}

enum OnDisk {
    Missing,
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
        let auto = self.on_disk(&auto_path, &id)?;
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
        let previous = self.on_disk(&previous_path, &previous_id)?;
        let new_slots = usize::from(matches!(auto, OnDisk::Missing))
            + usize::from(rotated.is_some() && matches!(previous, OnDisk::Missing));
        if new_slots > 0 && self.slot_files()? + new_slots > MAX_SLOTS {
            return Err(format!(
                "Application save store is limited to {MAX_SLOTS} slots"
            ));
        }
        let mut kept = Vec::new();
        if let Some(rotated) = rotated {
            let replaceable = match &previous {
                OnDisk::Missing => true,
                OnDisk::Record(_) => previous.envelope().is_some_and(guard.restorable),
                OnDisk::Unreadable => false,
            };
            if !replaceable {
                kept.push(self.put_aside(&previous_path, "previous", &previous)?);
            }
            self.publish(&previous_path, &rotated)?;
        } else if !matches!(auto, OnDisk::Missing) {
            kept.push(self.put_aside(&auto_path, "auto", &auto)?);
        }
        self.publish(&auto_path, &item)?;
        Ok(ProgressWrite::Written { revision, kept })
    }

    /// Move a progress slot file the store itself cannot read out of the way: left in place it
    /// would fail every later save, since a put checks the whole store. A record the store can
    /// read stays where it is, even if this build cannot restore it.
    pub(crate) fn put_aside_unreadable(&self, id: &str) -> Result<Option<KeptRecord>> {
        let _lock = self.lock_store()?;
        let path = self.slot_path(id)?;
        match self.on_disk(&path, id)? {
            unreadable @ OnDisk::Unreadable => {
                let slot = id.rsplit(':').next().unwrap_or("slot");
                self.put_aside(&path, slot, &unreadable).map(Some)
            }
            _ => Ok(None),
        }
    }

    fn on_disk(&self, path: &Path, id: &str) -> Result<OnDisk> {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(OnDisk::Missing),
            Err(error) => Err(error.to_string()),
            Ok(_) => Ok(self
                .read_item(path, Some(id))
                .map_or(OnDisk::Unreadable, OnDisk::Record)),
        }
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

    /// Numbered `000001-auto.json`, so the order needs no clock. An unreadable file is moved; a
    /// readable record is copied, so its slot is never empty before the replacement lands.
    fn put_aside(&self, path: &Path, slot: &str, found: &OnDisk) -> Result<KeptRecord> {
        let app_id = self
            .prefix
            .strip_prefix("desktop:")
            .and_then(|rest| rest.strip_suffix(':'))
            .ok_or("Invalid save store identity")?;
        let mut directory = self.root.clone();
        for part in [KEPT_DIR, app_id] {
            directory.push(part);
            if fs::symlink_metadata(&directory).is_err() {
                fs::create_dir(&directory).map_err(|e| e.to_string())?;
            }
            reject_symlinks(&directory)?;
        }
        let mut numbers = kept_numbers(&directory)?;
        let next = numbers.last().map_or(1, |(number, _)| number + 1);
        let name = format!("{next:06}-{slot}.json");
        let target = directory.join(&name);
        if matches!(found, OnDisk::Unreadable) {
            fs::rename(path, &target).map_err(|e| e.to_string())?;
            sync_directory(&self.root)?;
        } else {
            let mut source = fs::File::open(path).map_err(|e| e.to_string())?;
            let mut temporary =
                tempfile::NamedTempFile::new_in(&directory).map_err(|e| e.to_string())?;
            std::io::copy(&mut source, temporary.as_file_mut()).map_err(|e| e.to_string())?;
            temporary.as_file().sync_all().map_err(|e| e.to_string())?;
            temporary
                .persist(&target)
                .map_err(|e| e.error.to_string())?;
        }
        numbers.push((next, target));
        let excess = numbers.len().saturating_sub(MAX_KEPT);
        for (_, old) in numbers.drain(..excess) {
            fs::remove_file(old).map_err(|e| e.to_string())?;
        }
        sync_directory(&directory)?;
        Ok(KeptRecord {
            file: format!("{KEPT_DIR}/{app_id}/{name}"),
            dropped: excess,
        })
    }
}

/// The kept records of one application in order. Any other file there is left alone.
fn kept_numbers(directory: &Path) -> Result<Vec<(u64, PathBuf)>> {
    let mut numbers = Vec::new();
    for entry in fs::read_dir(directory).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if let Some(number) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .and_then(|stem| stem.split_once('-'))
            .filter(|(_, slot)| matches!(*slot, "auto" | "previous"))
            .and_then(|(number, _)| number.parse().ok())
        {
            numbers.push((number, entry.path()));
        }
    }
    numbers.sort_unstable();
    Ok(numbers)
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
        store.write_progress(
            item(score),
            ProgressGuard {
                own,
                unchanged: &|json| json.contains(&format!("\"score\":{score}}}")),
                restorable: &|json| !json.contains("\"score\":666}"),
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
                    .join("progress-kept/com.example.game/000001-auto.json")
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
        assert!(kept[0].file.ends_with("-previous.json"));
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
        let numbers: Vec<_> = kept_numbers(&directory)
            .unwrap()
            .into_iter()
            .map(|(number, _)| number)
            .collect();
        assert_eq!(numbers, (5..=12).collect::<Vec<_>>());
        assert!(directory.join("notes.txt").exists());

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
}
