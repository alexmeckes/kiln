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
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

const MAX_SAVE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PROGRESS_BYTES: usize = 1024 * 1024;
const MAX_RECORD_BYTES: u64 = 9 * 1024 * 1024 - 256;
const MAX_METADATA_BYTES: usize = 1900;
const MAX_SLOTS: usize = 64;
pub const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
pub const MAX_DOCUMENTS: usize = 64;
const DOCUMENTS_DIR: &str = "documents";

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum StorageRequest {
    Get {
        id: String,
    },
    GetAll,
    Put {
        item: Value,
        #[serde(default)]
        expected_revision: SlotRevisionGuard,
    },
    Delete {
        id: String,
        #[serde(default)]
        expected_revision: SlotRevisionGuard,
    },
}

/// Omission retains checkpoint compatibility; explicit null means create-only.
/// Progress writes always require an observed revision, including empty slots.
#[derive(Debug, Default)]
pub enum SlotRevisionGuard {
    #[default]
    Unchecked,
    Expected(Option<String>),
}

impl<'de> Deserialize<'de> for SlotRevisionGuard {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Ok(Self::Expected(Option::<String>::deserialize(deserializer)?))
    }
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

    /// Device preferences are separate from checkpoint/progress records and their budgets.
    #[cfg(feature = "player")]
    pub fn input_preferences(&self) -> Result<Option<engine_features::InputPreferences>> {
        reject_symlinks(&self.root)?;
        let path = self
            .root
            .join(format!("input-{}.settings", digest(self.prefix.as_bytes())));
        if !path.try_exists().map_err(|e| e.to_string())? {
            return Ok(None);
        }
        let bytes = read_regular(&path, 128 * 1024)?;
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("Invalid input preferences: {e}"))
    }

    #[cfg(feature = "player")]
    pub fn put_input_preferences(
        &self,
        preferences: &engine_features::InputPreferences,
    ) -> Result<()> {
        reject_symlinks(&self.root)?;
        let path = self
            .root
            .join(format!("input-{}.settings", digest(self.prefix.as_bytes())));
        if fs::symlink_metadata(&path).is_ok() {
            reject_symlinks(&path)?;
        }
        let mut temporary =
            tempfile::NamedTempFile::new_in(&self.root).map_err(|e| e.to_string())?;
        write_bounded_json(
            temporary.as_file_mut(),
            preferences,
            128 * 1024,
            "Input preferences exceed byte bound",
        )?;
        temporary.as_file().sync_all().map_err(|e| e.to_string())?;
        temporary.persist(path).map_err(|e| e.error.to_string())?;
        Ok(())
    }

    /// Atomically write a bounded JSON document (logs, settings, analytics) under
    /// `<data_dir>/documents/<name>.json`. Separate from the 64 save slots.
    pub fn write_document(&self, name: &str, document: &Value) -> Result<PathBuf> {
        validate_document_name(name)?;
        let bytes = serde_json::to_vec_pretty(document).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(format!(
                "Document '{name}' exceeds {} bytes ({} bytes)",
                MAX_DOCUMENT_BYTES,
                bytes.len()
            ));
        }
        let _lock = self.lock_store()?;
        let docs_dir = self.root.join(DOCUMENTS_DIR);
        if fs::symlink_metadata(&docs_dir).is_ok() {
            reject_symlinks(&docs_dir)?;
            if !docs_dir.is_dir() {
                return Err("Documents path is not a directory".into());
            }
        } else {
            fs::create_dir(&docs_dir).map_err(|e| e.to_string())?;
            reject_symlinks(&docs_dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&docs_dir, fs::Permissions::from_mode(0o700))
                    .map_err(|e| e.to_string())?;
            }
        }
        let filename = format!("{name}.json");
        let path = docs_dir.join(&filename);
        if fs::symlink_metadata(&path).is_ok() {
            reject_symlinks(&path)?;
        } else {
            let existing = count_documents(&docs_dir)?;
            if existing >= MAX_DOCUMENTS {
                return Err(format!(
                    "Application document store is limited to {MAX_DOCUMENTS} documents"
                ));
            }
        }
        let mut temporary =
            tempfile::NamedTempFile::new_in(&docs_dir).map_err(|e| e.to_string())?;
        temporary.write_all(&bytes).map_err(|e| e.to_string())?;
        temporary.as_file().sync_all().map_err(|e| e.to_string())?;
        temporary.persist(&path).map_err(|e| e.error.to_string())?;
        sync_directory(&docs_dir)?;
        Ok(path)
    }

    /// Read a previously written bounded JSON document under `<data_dir>/documents/<name>.json`.
    pub fn read_document(&self, name: &str) -> Result<Option<Value>> {
        validate_document_name(name)?;
        let _lock = self.lock_store()?;
        let docs_dir = self.root.join(DOCUMENTS_DIR);
        match fs::symlink_metadata(&docs_dir) {
            Ok(_) => {
                reject_symlinks(&docs_dir)?;
                if !docs_dir.is_dir() {
                    return Err("Documents path is not a directory".into());
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        }
        let path = docs_dir.join(format!("{name}.json"));
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                let bytes = read_regular(&path, MAX_DOCUMENT_BYTES as u64)?;
                serde_json::from_slice(&bytes)
                    .map(Some)
                    .map_err(|e| format!("Stored document '{name}' is invalid JSON: {e}"))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    /// List sorted document names currently stored in `<data_dir>/documents/`.
    pub fn list_documents(&self) -> Result<Vec<String>> {
        let _lock = self.lock_store()?;
        let docs_dir = self.root.join(DOCUMENTS_DIR);
        match fs::symlink_metadata(&docs_dir) {
            Ok(_) => reject_symlinks(&docs_dir)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&docs_dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if let Some(stem) = name.strip_suffix(".json")
                && validate_document_name(stem).is_ok()
            {
                names.push(stem.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    fn lock_store(&self) -> Result<fs::File> {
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
        Ok(lock)
    }

    pub fn execute(&self, request: StorageRequest) -> Result<Value> {
        let lock = self.lock_store()?;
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
            StorageRequest::Delete {
                id,
                expected_revision,
            } => {
                let path = self.slot_path(&id)?;
                self.check_revision(
                    &path,
                    &id,
                    &expected_revision,
                    id.strip_prefix(&self.prefix)
                        .is_some_and(|namespace| namespace.starts_with("progress:")),
                )?;
                if fs::symlink_metadata(&path).is_ok() {
                    self.read_item(&path, Some(&id))?;
                    fs::remove_file(path).map_err(|e| e.to_string())?;
                    sync_directory(&self.root)?;
                }
                Ok(Value::Null)
            }
            StorageRequest::Put {
                item,
                expected_revision,
            } => {
                self.validate_item(&item)?;
                let id = item["id"].as_str().ok_or("Save record has no ID")?;
                let path = self.slot_path(id)?;
                let existing = self.items()?;
                self.check_revision(
                    &path,
                    id,
                    &expected_revision,
                    item["format"] == "engine-progress-save",
                )?;
                if existing.len() >= MAX_SLOTS && !existing.iter().any(|entry| entry["id"] == id) {
                    return Err("Application save store is limited to 64 slots".into());
                }
                let mut temporary =
                    tempfile::NamedTempFile::new_in(&self.root).map_err(|e| e.to_string())?;
                write_bounded_json(
                    temporary.as_file_mut(),
                    &item,
                    MAX_RECORD_BYTES,
                    "Encoded save record exceeds 9 MiB",
                )?;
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

    fn check_revision(
        &self,
        path: &Path,
        id: &str,
        guard: &SlotRevisionGuard,
        required: bool,
    ) -> Result<()> {
        let expected =
            match guard {
                SlotRevisionGuard::Unchecked if required => return Err(
                    "Progress save requires an observed expected_revision (null for an empty slot)"
                        .into(),
                ),
                SlotRevisionGuard::Unchecked => return Ok(()),
                SlotRevisionGuard::Expected(expected) => expected,
            };
        if expected
            .as_ref()
            .is_some_and(|revision| !is_revision(revision))
        {
            return Err("Invalid expected save revision".into());
        }
        let actual = match fs::symlink_metadata(path) {
            Ok(_) => {
                let record = self.read_item(path, Some(id))?;
                Some(digest(
                    record["json"]
                        .as_str()
                        .ok_or("Stored save has no JSON")?
                        .as_bytes(),
                ))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.to_string()),
        };
        if actual.as_deref() != expected.as_deref() {
            return Err(
                "Save slot changed since inspection; inspect and reconsider before replacing it"
                    .into(),
            );
        }
        Ok(())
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
                .all(|b| b.is_ascii_alphanumeric() || b"_:-.".contains(&b))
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
            "revision",
            "game_id",
            "schema_version",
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
        let save = envelope(json).map_err(|e| format!("Save envelope is invalid JSON: {e}"))?;
        let progress = save["format"] == "engine-progress-save";
        let namespace = id.strip_prefix(&self.prefix).unwrap_or("");
        if progress != namespace.starts_with("progress:") {
            return Err("Progress saves require their dedicated progress namespace".into());
        }
        if progress {
            if json.len() > MAX_PROGRESS_BYTES {
                return Err("Progress save exceeds 1 MiB".into());
            }
            let game_id = save["game_id"]
                .as_str()
                .ok_or("Progress save requires a game_id")?;
            if !matches!(save["version"].as_u64(), Some(1 | 2))
                || save["schema_version"]
                    .as_u64()
                    .is_none_or(|version| version == 0)
                || namespace != format!("progress:{game_id}:{slot}")
                || item["game_id"] != save["game_id"]
                || item["schema_version"] != save["schema_version"]
                || item["format"] != save["format"]
                || item["label"] != save["label"]
                || item["revision"].as_str() != Some(digest(json.as_bytes()).as_str())
                || ["tick", "build", "world_id", "active_scene", "session_tick"]
                    .iter()
                    .any(|field| object.contains_key(*field))
            {
                return Err("Progress save metadata or revision differs from its envelope".into());
            }
        } else if !save.is_object()
            || !matches!(
                save["format"].as_str(),
                Some("engine-save" | "engine-session-save")
            )
        {
            return Err("Save envelope format is unsupported".into());
        }
        if !progress
            && (object.contains_key("game_id")
                || object.contains_key("schema_version")
                || object.get("revision").is_some_and(|revision| {
                    revision.as_str() != Some(digest(json.as_bytes()).as_str())
                }))
        {
            return Err("Checkpoint metadata contains invalid progress fields or revision".into());
        }
        if !progress
            && (item["format"] != save["format"]
                || item["tick"] != save["checkpoint"]["tick"]
                || item["build"] != save["checkpoint"]["catalog_hash"]
                || item["label"] != save["label"])
        {
            return Err("Save metadata differs from its envelope".into());
        }
        if (!progress && (item["tick"].as_u64().is_none() || item["build"].as_str().is_none()))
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
        if metadata_encoded_len(object)? > MAX_METADATA_BYTES {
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

    /// Top-level slot records `items()` would reject (corrupt, wrong identity, unrecognised
    /// name). One of them fails every later `Put`, so a mobile launch moves them aside.
    #[cfg(feature = "mobile")]
    pub(crate) fn unreadable_records(&self) -> Result<Vec<PathBuf>> {
        let mut bad = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.ends_with(".json") || name == MOBILE_HOST_STATE {
                continue;
            }
            let named = name.len() == 69 && is_revision(&name[..64]);
            if !named || self.read_item(&path, None).is_err() {
                bad.push(path);
            }
        }
        Ok(bad)
    }

    fn items(&self) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        for entry in fs::read_dir(&self.root).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let name = name.to_str().ok_or("Invalid save filename")?;
            // Atomic-write temporary files and the lock are not published slots, nor is the
            // mobile host's own state file beside them (`docs/mobile-hosts.md` Slots).
            if !name.ends_with(".json") || name == MOBILE_HOST_STATE {
                continue;
            }
            if name.len() != 69 || !is_revision(&name[..64]) {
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

/// The top-level fields `validate_item` compares.
const ENVELOPE: &[&str] = &[
    "format",
    "version",
    "label",
    "game_id",
    "schema_version",
    "world_id",
    "active_scene",
    "session_tick",
];
/// The compared fields of a save envelope, and `checkpoint.{tick, catalog_hash}`, without the
/// rest of the tree. It refuses every text a full parse into `Value` refuses.
fn envelope(json: &str) -> serde_json::Result<Value> {
    let mut de = serde_json::Deserializer::from_str(json);
    let value = serde::de::DeserializeSeed::deserialize(
        Keep {
            fields: ENVELOPE,
            checkpoint: true,
        },
        &mut de,
    )?;
    de.end()?;
    Ok(value)
}
/// Keeps `fields` of an object; a value that is not an object becomes null.
struct Keep {
    fields: &'static [&'static str],
    checkpoint: bool,
}
impl<'de> serde::de::DeserializeSeed<'de> for Keep {
    type Value = Value;
    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        d: D,
    ) -> std::result::Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}
// Everything discarded still goes through `deserialize_any`, never `IgnoredAny`, which skips the
// depth limit, the number range and the lone surrogate checks.
impl<'de> serde::de::Visitor<'de> for Keep {
    type Value = Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("any valid JSON value")
    }
    fn visit_bool<E>(self, _: bool) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_i64<E>(self, _: i64) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_u64<E>(self, _: u64) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_f64<E>(self, _: f64) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_str<E>(self, _: &str) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_unit<E>(self) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut a: A,
    ) -> std::result::Result<Value, A::Error> {
        while a
            .next_element_seed(Keep {
                fields: &[],
                checkpoint: false,
            })?
            .is_some()
        {}
        Ok(Value::Null)
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut a: A,
    ) -> std::result::Result<Value, A::Error> {
        let mut kept = serde_json::Map::new();
        while let Some(key) = a.next_key::<std::borrow::Cow<'de, str>>()? {
            if self.checkpoint && key == "checkpoint" {
                kept.insert(
                    key.into_owned(),
                    a.next_value_seed(Keep {
                        fields: &["tick", "catalog_hash"],
                        checkpoint: false,
                    })?,
                );
            } else if self.fields.contains(&&*key) {
                kept.insert(key.into_owned(), a.next_value()?);
            } else {
                a.next_value_seed(Keep {
                    fields: &[],
                    checkpoint: false,
                })?;
            }
        }
        Ok(Value::Object(kept))
    }
}

fn is_revision(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Counts serialized bytes without allocating an output buffer.
struct CountingWriter(usize);

impl Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Streams JSON directly to a buffered file while enforcing a hard byte limit,
/// avoiding multi-megabyte intermediate `Vec<u8>` allocations.
struct BoundedWriter<W> {
    inner: W,
    written: u64,
    limit: u64,
    exceeded: bool,
}

impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written.saturating_add(buf.len() as u64) > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::other("byte limit exceeded"));
        }
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn write_bounded_json<T: serde::Serialize + ?Sized>(
    file: &mut fs::File,
    value: &T,
    limit: u64,
    limit_error: &str,
) -> Result<()> {
    let mut writer = BoundedWriter {
        inner: BufWriter::new(file),
        written: 0,
        limit,
        exceeded: false,
    };
    if let Err(error) = serde_json::to_writer(&mut writer, value) {
        return Err(if writer.exceeded {
            limit_error.into()
        } else {
            error.to_string()
        });
    }
    writer.flush().map_err(|e| {
        if writer.exceeded {
            limit_error.into()
        } else {
            e.to_string()
        }
    })
}

/// Borrowed view of a save record's JSON object omitting the `"json"` payload, so
/// metadata size checks never clone multi-megabyte save payloads.
struct MetadataWithoutJson<'a>(&'a serde_json::Map<String, Value>);

impl serde::Serialize for MetadataWithoutJson<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let len = self.0.len() - usize::from(self.0.contains_key("json"));
        let mut map = serializer.serialize_map(Some(len))?;
        for (key, value) in self.0 {
            if key != "json" {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

fn metadata_encoded_len(object: &serde_json::Map<String, Value>) -> Result<usize> {
    let mut counter = CountingWriter(0);
    serde_json::to_writer(&mut counter, &MetadataWithoutJson(object)).map_err(|e| e.to_string())?;
    Ok(counter.0)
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

/// Validate a bounded document filename stem (no path separators, traversal, hidden files,
/// trailing dots, or Windows reserved device names).
pub fn validate_document_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains("..")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(format!(
            "Invalid document name '{name}': expected 1..64 ASCII [A-Za-z0-9._-] without leading/trailing '.' or '..'"
        ));
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err(format!("Reserved document name is not allowed: '{name}'"));
    }
    Ok(())
}

fn count_documents(docs_dir: &Path) -> Result<usize> {
    let mut count = 0usize;
    for entry in fs::read_dir(docs_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.ends_with(".json"))
        {
            count += 1;
        }
    }
    Ok(count)
}

/// The mobile host's state file (`saves/mobile-host.json`): never a slot record.
pub(crate) const MOBILE_HOST_STATE: &str = "mobile-host.json";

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
    fn envelope_reads_and_refuses_like_a_full_parse() {
        let checkpoint =
            r#""checkpoint":{"tick":7,"catalog_hash":"c","scene":{"a":[1.5,"x",null]}}"#;
        let head = r#""format":"engine-save","version":1,"label":"Slot""#;
        let inside =
            |scene: &str| format!(r#"{{{head},"checkpoint":{{"tick":7,"scene":{scene}}}}}"#);
        let normal = format!("{{{head},{checkpoint}}}");
        let rows = [
            normal.clone(),
            format!(r#"{{{head},"checkpoint":"text"}}"#),
            format!(r#"{{{head},"checkpoint":[{{"tick":7}}]}}"#),
            format!("{{{head}}}"),
            format!(r#"{{{head},"format":"other",{checkpoint}}}"#),
            format!(r#"{{{head},{checkpoint},"checkpoint":{{"tick":8}}}}"#),
            r#"[{"format":"engine-save"}]"#.to_owned(),
            "null".to_owned(),
            inside("1e999"),
            inside(r#""\ud800""#),
            inside(&format!("{}{}", "[".repeat(200), "]".repeat(200))),
            format!("{normal} x"),
            normal[..normal.len() - 2].to_owned(),
        ];
        for text in rows {
            let full = serde_json::from_str::<Value>(&text);
            let kept = envelope(&text);
            assert_eq!(kept.is_ok(), full.is_ok(), "{text}");
            let (Ok(kept), Ok(full)) = (kept, full) else {
                continue;
            };
            assert_eq!(kept.is_object(), full.is_object(), "{text}");
            for field in ENVELOPE {
                assert_eq!(kept[*field], full[*field], "{field}: {text}");
            }
            for field in ["tick", "catalog_hash"] {
                assert_eq!(
                    kept["checkpoint"][field], full["checkpoint"][field],
                    "{field}: {text}"
                );
            }
        }
    }

    #[cfg(feature = "player")]
    #[test]
    fn input_preferences_survive_reopen_without_entering_save_slots() {
        let (_directory, store) = store();
        assert!(store.input_preferences().unwrap().is_none());
        let preferences = engine_features::InputPreferences::default();
        store.put_input_preferences(&preferences).unwrap();
        let reopened = SaveStore::open(&store.root, "com.example.game").unwrap();
        assert_eq!(
            serde_json::to_value(reopened.input_preferences().unwrap().unwrap()).unwrap(),
            serde_json::to_value(preferences).unwrap()
        );
        assert_eq!(reopened.execute(StorageRequest::GetAll).unwrap(), json!([]));
    }

    #[cfg(feature = "player")]
    #[test]
    fn input_preferences_are_isolated_for_apps_sharing_a_data_directory() {
        let (_directory, first) = store();
        let second = SaveStore::open(&first.root, "com.example.other").unwrap();
        first
            .put_input_preferences(&engine_features::InputPreferences::default())
            .unwrap();
        assert!(first.input_preferences().unwrap().is_some());
        assert!(second.input_preferences().unwrap().is_none());
        second
            .put_input_preferences(&engine_features::InputPreferences::default())
            .unwrap();
        assert!(second.input_preferences().unwrap().is_some());
        let preference_files = fs::read_dir(&first.root)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "settings")
            })
            .count();
        assert_eq!(preference_files, 2);
    }

    fn progress_item(version: u32, data: Value) -> Value {
        progress_envelope_item(1, version, data)
    }

    fn progress_envelope_item(envelope: u32, version: u32, data: Value) -> Value {
        let save = json!({"format":"engine-progress-save","version":envelope,"game_id":"com.example.quest",
            "schema_version":version,"label":"progress","data":data,"seed":17,
            "provenance":{"application_identity":null,"catalog_hash":"a".repeat(64)},"checksum":"b".repeat(64)}).to_string();
        json!({"id":"desktop:com.example.game:progress:com.example.quest:quick","slot":"quick",
            "label":"progress","format":"engine-progress-save","game_id":"com.example.quest","schema_version":version,
            "revision":digest(save.as_bytes()),"updated_at":"2026-10-08T00:00:00Z","json":save})
    }

    #[test]
    fn progress_requires_observed_revision_without_changing_legacy_checkpoints() {
        let (_temp, store) = store();
        let checkpoint = test_item("desktop:com.example.game:scene:quick", 9);
        store
            .execute(serde_json::from_value(json!({"action":"put","item":checkpoint})).unwrap())
            .unwrap();
        let item = progress_item(1, json!([1, 2]));
        let id = item["id"].as_str().unwrap();
        assert!(
            store
                .execute(serde_json::from_value(json!({"action":"put","item":item})).unwrap())
                .unwrap_err()
                .contains("expected_revision")
        );
        store
            .execute(
                serde_json::from_value(
                    json!({"action":"put","item":item,"expected_revision":null}),
                )
                .unwrap(),
            )
            .unwrap();
        let before = fs::read(store.slot_path(id).unwrap()).unwrap();
        let updated = progress_item(2, json!({"unlocked":true}));
        for guard in [Value::Null, json!("a".repeat(64)), json!(false)] {
            let request = serde_json::from_value(
                json!({"action":"put","item":updated,"expected_revision":guard}),
            );
            assert!(request.is_err() || store.execute(request.unwrap()).is_err());
            assert_eq!(fs::read(store.slot_path(id).unwrap()).unwrap(), before);
        }
        store
            .execute(
                serde_json::from_value(
                    json!({"action":"put","item":updated,"expected_revision":item["revision"]}),
                )
                .unwrap(),
            )
            .unwrap();
        assert!(
            store
                .execute(serde_json::from_value(json!({"action":"delete","id":id})).unwrap())
                .is_err()
        );
        assert!(
            store
                .execute(
                    serde_json::from_value(
                        json!({"action":"delete","id":id,"expected_revision":item["revision"]})
                    )
                    .unwrap()
                )
                .is_err()
        );
        store
            .execute(
                serde_json::from_value(
                    json!({"action":"delete","id":id,"expected_revision":updated["revision"]}),
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(
            store
                .execute(StorageRequest::Get {
                    id: checkpoint["id"].as_str().unwrap().into()
                })
                .unwrap(),
            checkpoint
        );
    }

    #[test]
    fn progress_bounds_metadata_and_dedicated_namespace_are_checked_before_publication() {
        let (_temp, store) = store();
        let original = progress_item(1, json!(true));
        store
            .execute(
                serde_json::from_value(
                    json!({"action":"put","item":original,"expected_revision":null}),
                )
                .unwrap(),
            )
            .unwrap();
        let id = original["id"].as_str().unwrap();
        let path = store.slot_path(id).unwrap();
        let before = fs::read(&path).unwrap();
        let mut wrong_game = original.clone();
        wrong_game["game_id"] = json!("another.game");
        let mut wrong_revision = original.clone();
        wrong_revision["revision"] = json!("c".repeat(64));
        let mut wrong_namespace = original.clone();
        wrong_namespace["id"] = json!("desktop:com.example.game:scene:quick");
        let oversized = progress_item(1, json!("x".repeat(MAX_PROGRESS_BYTES)));
        for item in [wrong_game, wrong_revision, wrong_namespace, oversized] {
            assert!(store.execute(serde_json::from_value(json!({"action":"put","item":item,"expected_revision":original["revision"]})).unwrap()).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
        }
    }

    #[test]
    fn progress_envelope_versions_one_and_two_are_stored_and_others_refused() {
        let (_temp, store) = store();
        let put = |item: &Value, expected: Value| {
            store.execute(
                serde_json::from_value(
                    json!({"action":"put","item":item,"expected_revision":expected}),
                )
                .unwrap(),
            )
        };
        let one = progress_envelope_item(1, 1, json!({"level":1}));
        let two = progress_envelope_item(2, 1, json!({"level":2}));
        put(&one, Value::Null).unwrap();
        put(&two, one["revision"].clone()).unwrap();
        for envelope in [0, 3] {
            let item = progress_envelope_item(envelope, 1, json!({"level":3}));
            assert!(put(&item, two["revision"].clone()).is_err());
        }
        let stored = store
            .execute(StorageRequest::Get {
                id: two["id"].as_str().unwrap().into(),
            })
            .unwrap();
        assert_eq!(stored, two);
    }

    #[test]
    fn concurrent_progress_creates_cannot_bypass_the_empty_slot_guard() {
        let (_temp, store) = store();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let peers: Vec<_> = (0..2).map(|index| {
            let root = store.root.clone(); let barrier = barrier.clone();
            std::thread::spawn(move || {
                let peer = SaveStore::open(&root,"com.example.game").unwrap();
                barrier.wait();
                peer.execute(serde_json::from_value(json!({"action":"put","item":progress_item(1,json!(index)),"expected_revision":null})).unwrap()).is_ok()
            })
        }).collect();
        assert_eq!(
            peers
                .into_iter()
                .map(|peer| usize::from(peer.join().unwrap()))
                .sum::<usize>(),
            1
        );
        assert_eq!(
            store
                .execute(StorageRequest::GetAll)
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn native_slots_survive_reopen_and_list_only_metadata() {
        let (_temp, store) = store();
        let id = "desktop:com.example.game:scene:quick";
        let item = test_item(id, 12);
        assert!(
            store
                .execute(StorageRequest::Put {
                    item: item.clone(),
                    expected_revision: SlotRevisionGuard::Unchecked
                })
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
            .execute(StorageRequest::Delete {
                id: id.into(),
                expected_revision: SlotRevisionGuard::Unchecked,
            })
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
                    expected_revision: SlotRevisionGuard::Unchecked,
                    item: test_item(&format!("desktop:com.example.game:scene:s{index}"), index),
                })
                .unwrap();
        }
        assert!(
            store
                .execute(StorageRequest::Put {
                    expected_revision: SlotRevisionGuard::Unchecked,
                    item: test_item("desktop:com.example.game:scene:extra", 0)
                })
                .is_err()
        );
        store
            .execute(StorageRequest::Put {
                expected_revision: SlotRevisionGuard::Unchecked,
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
            .execute(StorageRequest::Put {
                item: item.clone(),
                expected_revision: SlotRevisionGuard::Unchecked,
            })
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
                .execute(StorageRequest::Put {
                    item: mismatch,
                    expected_revision: SlotRevisionGuard::Unchecked
                })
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
    #[test]
    fn host_state_file_is_not_a_slot() {
        let (_directory, store) = store();
        let item = test_item("desktop:com.example.game:scene:quick", 3);
        store
            .execute(serde_json::from_value(json!({"action":"put","item":item})).unwrap())
            .unwrap();
        fs::write(
            store.root.join(MOBILE_HOST_STATE),
            br#"{"format":"engine.mobile-host@1"}"#,
        )
        .unwrap();
        let all = store
            .execute(serde_json::from_value(json!({"action":"get_all"})).unwrap())
            .unwrap();
        assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
        // Any other non-digest JSON name is still an error.
        fs::write(store.root.join("other.json"), b"{}").unwrap();
        assert_eq!(
            store
                .execute(serde_json::from_value(json!({"action":"get_all"})).unwrap())
                .unwrap_err(),
            "Unrecognized save filename"
        );
    }

    #[test]
    fn documents_write_read_overwrite_and_stay_isolated_from_save_slots() {
        let (_directory, store) = store();
        assert_eq!(store.read_document("run-log").unwrap(), None);
        assert!(store.list_documents().unwrap().is_empty());

        let first = json!({"run": 1, "score": 420, "tags": ["boss", "clear"]});
        let path = store.write_document("run-log", &first).unwrap();
        assert!(path.ends_with(Path::new("documents").join("run-log.json")));
        assert_eq!(store.read_document("run-log").unwrap(), Some(first));

        // Atomic overwrite replaces the existing document cleanly.
        let updated = json!({"run": 2, "score": 999});
        store.write_document("run-log", &updated).unwrap();
        assert_eq!(store.read_document("run-log").unwrap(), Some(updated));
        assert_eq!(store.list_documents().unwrap(), vec!["run-log".to_owned()]);

        // Documents live under documents/ and never pollute the 64 save slots.
        assert_eq!(store.execute(StorageRequest::GetAll).unwrap(), json!([]));
    }

    #[test]
    fn documents_reject_traversal_reserved_names_oversize_and_cap() {
        let (_directory, store) = store();
        for bad in [
            "",
            ".",
            "..",
            "../escape",
            "sub/file",
            "sub\\file",
            ".hidden",
            "trailing.",
            "a..b",
            "CON",
            "nul.txt",
            "COM1",
            "lpt9.log",
            "has space",
            &"a".repeat(65),
        ] {
            assert!(
                store.write_document(bad, &json!({"ok": true})).is_err(),
                "expected document name {bad:?} to be rejected"
            );
            assert!(
                store.read_document(bad).is_err(),
                "expected read of {bad:?} to be rejected"
            );
        }

        // Reject oversized JSON document (> 1 MiB).
        let huge = json!({"blob": "x".repeat(MAX_DOCUMENT_BYTES)});
        assert!(store.write_document("oversize", &huge).is_err());

        // Enforce the 64-document cap while still allowing overwrites of existing names.
        for index in 0..MAX_DOCUMENTS {
            store
                .write_document(&format!("doc-{index:02}"), &json!({"index": index}))
                .unwrap();
        }
        assert!(
            store
                .write_document("doc-64", &json!({"overflow": true}))
                .is_err()
        );
        // Overwriting an existing document still succeeds at the cap.
        store
            .write_document("doc-00", &json!({"index": 0, "updated": true}))
            .unwrap();
    }

    #[test]
    fn metadata_encoded_len_matches_serialized_metadata_without_json() {
        let item = json!({
            "id": "slot-1",
            "namespace": "progress:game:slot-1",
            "game_id": "game",
            "schema_version": 1,
            "format": "engine-progress-save",
            "label": "Run \"Alpha\" \\ 1",
            "revision": "a".repeat(64),
            "updated_at": "2026-01-01T00:00:00Z",
            "json": "x".repeat(64 * 1024),
        });
        let object = item.as_object().unwrap();
        let expected = serde_json::to_vec(&metadata(item.clone())).unwrap().len();
        assert_eq!(metadata_encoded_len(object).unwrap(), expected);

        let without_json = json!({"id": "slot-2", "tick": 42, "label": "empty"});
        let expected_no_json = serde_json::to_vec(&metadata(without_json.clone()))
            .unwrap()
            .len();
        assert_eq!(
            metadata_encoded_len(without_json.as_object().unwrap()).unwrap(),
            expected_no_json
        );
    }
}
