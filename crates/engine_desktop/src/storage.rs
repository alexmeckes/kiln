use crate::{
    Result, digest,
    package::{read_regular, reject_symlinks, validate_app_id},
};
use serde::Deserialize;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const MAX_SAVE_BYTES: usize = 8 * 1024 * 1024;
const MAX_RECORD_BYTES: u64 = 9 * 1024 * 1024 - 256;
const MAX_METADATA_BYTES: usize = 1900;
const MAX_SLOTS: usize = 64;

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum StorageRequest {
    Get { id: String },
    GetAll,
    Put { item: Value },
    Delete { id: String },
}

/// Native storage is application-scoped and intentionally knows no scene rules.
/// The exact envelope is validated again by the game's Wasm runtime on restore.
pub struct SaveStore {
    root: PathBuf,
    prefix: String,
}

impl SaveStore {
    pub fn open(root: &Path, app_id: &str) -> Result<Self> {
        validate_app_id(app_id)?;
        // Validate the nearest existing ancestor before creating directories: a
        // chosen user-data path must not tunnel through a symbolic link.
        let mut ancestor = root;
        while !ancestor.exists() {
            ancestor = ancestor
                .parent()
                .ok_or("Save directory has no existing parent")?;
        }
        reject_symlinks(ancestor)?;
        fs::create_dir_all(root).map_err(|e| e.to_string())?;
        reject_symlinks(root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root, fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        Ok(Self {
            root: root.to_owned(),
            prefix: format!("desktop:{app_id}:"),
        })
    }

    pub fn execute(&self, request: StorageRequest) -> Result<Value> {
        reject_symlinks(&self.root)?;
        let lock_path = self.root.join(".lock");
        if fs::symlink_metadata(&lock_path).is_ok() {
            reject_symlinks(&lock_path)?;
        }
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|e| e.to_string())?;
        fs2::FileExt::lock_exclusive(&lock).map_err(|e| e.to_string())?;
        // The OS lock covers enumeration + publication across simultaneous app
        // processes, so the slot budget cannot be bypassed by competing puts.
        let result = match request {
            StorageRequest::Get { id } => {
                let path = self.slot_path(&id)?;
                match fs::symlink_metadata(&path) {
                    Ok(_) => self.read_item(&path, Some(&id)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
                    Err(error) => Err(error.to_string()),
                }
            }
            StorageRequest::GetAll => Ok(Value::Array(
                self.items()?.into_iter().map(metadata).collect(),
            )),
            StorageRequest::Delete { id } => {
                let path = self.slot_path(&id)?;
                if fs::symlink_metadata(&path).is_ok() {
                    self.read_item(&path, Some(&id))?;
                    fs::remove_file(path).map_err(|e| e.to_string())?;
                    sync_directory(&self.root)?;
                }
                Ok(Value::Null)
            }
            StorageRequest::Put { item } => {
                self.validate_item(&item)?;
                let id = item["id"].as_str().ok_or("Save record has no ID")?;
                let path = self.slot_path(id)?;
                let existing = self.items()?;
                if existing.len() >= MAX_SLOTS && !existing.iter().any(|entry| entry["id"] == id) {
                    return Err("Application save store is limited to 64 slots".into());
                }
                let bytes = serde_json::to_vec(&item).map_err(|e| e.to_string())?;
                if bytes.len() as u64 > MAX_RECORD_BYTES {
                    return Err("Encoded save record exceeds 9 MiB".into());
                }
                let mut temporary =
                    tempfile::NamedTempFile::new_in(&self.root).map_err(|e| e.to_string())?;
                temporary.write_all(&bytes).map_err(|e| e.to_string())?;
                temporary.as_file().sync_all().map_err(|e| e.to_string())?;
                temporary.persist(path).map_err(|e| e.error.to_string())?;
                sync_directory(&self.root)?;
                Ok(metadata(item))
            }
        };
        drop(lock);
        result
    }

    fn slot_path(&self, id: &str) -> Result<PathBuf> {
        self.validate_id(id)?;
        Ok(self.root.join(format!("{}.json", digest(id.as_bytes()))))
    }

    fn validate_id(&self, id: &str) -> Result<()> {
        let suffix = id
            .strip_prefix(&self.prefix)
            .ok_or("Save ID belongs to another application")?;
        let (namespace, slot) = suffix
            .rsplit_once(':')
            .ok_or("Save ID requires a namespace and slot")?;
        if id.len() > 512
            || namespace.is_empty()
            || namespace.len() > 256
            || !namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_:-".contains(&b))
            || slot.is_empty()
            || slot.len() > 64
            || !slot
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Err("Invalid application save ID".into());
        }
        Ok(())
    }

    fn validate_item(&self, item: &Value) -> Result<()> {
        let object = item.as_object().ok_or("Save record must be an object")?;
        let fields = [
            "id",
            "slot",
            "label",
            "format",
            "world_id",
            "active_scene",
            "session_tick",
            "tick",
            "build",
            "updated_at",
            "json",
        ];
        if object.keys().any(|field| !fields.contains(&field.as_str())) {
            return Err("Save record contains an unknown field".into());
        }
        let id = item["id"]
            .as_str()
            .ok_or("Save record ID must be a string")?;
        self.validate_id(id)?;
        let slot = item["slot"]
            .as_str()
            .ok_or("Save record slot must be a string")?;
        if id.rsplit_once(':').map(|(_, value)| value) != Some(slot) {
            return Err("Save record slot differs from its ID".into());
        }
        let json = item["json"]
            .as_str()
            .ok_or("Save record json must be a string")?;
        if json.len() > MAX_SAVE_BYTES {
            return Err("Save exceeds 8 MiB".into());
        }
        let save: Value = serde_json::from_str(json)
            .map_err(|e| format!("Save envelope is invalid JSON: {e}"))?;
        if !save.is_object()
            || !matches!(
                save["format"].as_str(),
                Some("engine-save" | "engine-session-save")
            )
        {
            return Err("Save envelope format is unsupported".into());
        }
        if item["format"] != save["format"]
            || item["tick"] != save["checkpoint"]["tick"]
            || item["build"] != save["checkpoint"]["catalog_hash"]
            || item["label"] != save["label"]
        {
            return Err("Save metadata differs from its envelope".into());
        }
        if item["tick"].as_u64().is_none()
            || item["build"].as_str().is_none()
            || item["updated_at"]
                .as_str()
                .is_none_or(|value| value.is_empty() || value.len() > 64)
        {
            return Err("Save metadata has invalid field types".into());
        }
        if save["format"] == "engine-session-save" {
            for field in ["world_id", "active_scene", "session_tick"] {
                if item[field] != save[field] {
                    return Err(format!("Save metadata differs at {field}"));
                }
            }
        }
        if serde_json::to_vec(&metadata(item.clone()))
            .map_err(|e| e.to_string())?
            .len()
            > MAX_METADATA_BYTES
        {
            return Err("Save metadata exceeds its 1900-byte bound".into());
        }
        Ok(())
    }

    fn read_item(&self, path: &Path, expected_id: Option<&str>) -> Result<Value> {
        let item: Value = serde_json::from_slice(&read_regular(path, MAX_RECORD_BYTES)?)
            .map_err(|e| format!("Stored save is corrupt: {e}"))?;
        self.validate_item(&item)?;
        let id = item["id"].as_str().ok_or("Save record has no ID")?;
        if expected_id.is_some_and(|expected| expected != id) || self.slot_path(id)? != path {
            return Err("Stored save identity differs from its file".into());
        }
        Ok(item)
    }

    fn items(&self) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let name = name.to_str().ok_or("Invalid save filename")?;
            // Atomic-write temporary files and the lock are not published slots.
            if !name.ends_with(".json") {
                continue;
            }
            if name.len() != 69
                || !name[..64]
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err("Unrecognized save filename".into());
            }
            // Validate one complete envelope at a time, retaining only bounded
            // metadata. Listing 64 maximum-sized saves must not allocate 576 MiB.
            items.push(metadata(self.read_item(&entry.path(), None)?));
            if items.len() > MAX_SLOTS {
                return Err("Application save store exceeds 64 slots".into());
            }
        }
        items.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
        Ok(items)
    }
}

fn metadata(mut item: Value) -> Value {
    if let Some(object) = item.as_object_mut() {
        object.remove("json");
    }
    item
}

fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|e| e.to_string())?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
pub(crate) fn test_item(id: &str, tick: u64) -> Value {
    let save = json!({"format":"engine-save", "label":"test", "checkpoint":{"tick":tick,"catalog_hash":"build"}});
    json!({"id":id,"slot":id.rsplit(':').next(),"label":"test","format":"engine-save","tick":tick,"build":"build","updated_at":"2026-10-08T00:00:00Z","json":save.to_string()})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, SaveStore) {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("saves");
        let store = SaveStore::open(&root, "com.example.game").unwrap();
        (temp, store)
    }

    #[test]
    fn native_slots_survive_reopen_and_list_only_metadata() {
        let (_temp, store) = store();
        let id = "desktop:com.example.game:scene:quick";
        let item = test_item(id, 12);
        assert!(
            store
                .execute(StorageRequest::Put { item: item.clone() })
                .unwrap()
                .get("json")
                .is_none()
        );
        let reopened = SaveStore::open(&store.root, "com.example.game").unwrap();
        assert_eq!(
            reopened
                .execute(StorageRequest::Get { id: id.into() })
                .unwrap(),
            item
        );
        let items = reopened.execute(StorageRequest::GetAll).unwrap();
        assert_eq!(items.as_array().unwrap().len(), 1);
        assert!(items[0].get("json").is_none());
        reopened
            .execute(StorageRequest::Delete { id: id.into() })
            .unwrap();
        assert_eq!(
            reopened
                .execute(StorageRequest::Get { id: id.into() })
                .unwrap(),
            Value::Null
        );
    }

    #[test]
    fn slot_limit_allows_atomic_replacement_and_rejects_extra_slots() {
        let (_temp, store) = store();
        for index in 0..64 {
            store
                .execute(StorageRequest::Put {
                    item: test_item(&format!("desktop:com.example.game:scene:s{index}"), index),
                })
                .unwrap();
        }
        assert!(
            store
                .execute(StorageRequest::Put {
                    item: test_item("desktop:com.example.game:scene:extra", 0)
                })
                .is_err()
        );
        store
            .execute(StorageRequest::Put {
                item: test_item("desktop:com.example.game:scene:s0", 999),
            })
            .unwrap();
        assert_eq!(
            store
                .execute(StorageRequest::Get {
                    id: "desktop:com.example.game:scene:s0".into()
                })
                .unwrap()["tick"],
            999
        );
    }

    #[test]
    fn invalid_ids_metadata_and_corrupt_records_never_replace_valid_save() {
        let (_temp, store) = store();
        let id = "desktop:com.example.game:scene:quick";
        let item = test_item(id, 12);
        store
            .execute(StorageRequest::Put { item: item.clone() })
            .unwrap();
        for bad in [
            "desktop:com.other.game:scene:quick",
            "desktop:com.example.game:../../secret:quick",
            "desktop:com.example.game:scene:../outside",
        ] {
            assert!(
                store
                    .execute(StorageRequest::Get { id: bad.into() })
                    .is_err()
            );
        }
        let mut mismatch = item.clone();
        mismatch["tick"] = json!(13);
        assert!(
            store
                .execute(StorageRequest::Put { item: mismatch })
                .is_err()
        );
        assert_eq!(
            store
                .execute(StorageRequest::Get { id: id.into() })
                .unwrap(),
            item
        );
        fs::write(store.slot_path(id).unwrap(), "broken").unwrap();
        assert!(
            store
                .execute(StorageRequest::Get { id: id.into() })
                .is_err()
        );
        assert!(store.execute(StorageRequest::GetAll).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn linked_save_files_and_linked_directory_are_rejected() {
        use std::os::unix::fs::symlink;
        let (temp, store) = store();
        let id = "desktop:com.example.game:scene:quick";
        let outside = fs::canonicalize(temp.path()).unwrap().join("outside");
        fs::write(&outside, serde_json::to_vec(&test_item(id, 1)).unwrap()).unwrap();
        symlink(&outside, store.slot_path(id).unwrap()).unwrap();
        assert!(
            store
                .execute(StorageRequest::Get { id: id.into() })
                .is_err()
        );
        let linked = store.root.with_file_name("linked");
        symlink(&store.root, &linked).unwrap();
        assert!(SaveStore::open(&linked, "com.example.game").is_err());
    }
}
