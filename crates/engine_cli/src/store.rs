//! Guarded, durable transactions for one existing scene file.
//!
//! This journal does not provide isolation from writers ignoring its advisory lock.
//! Recovery refuses a third file value instead of overwriting external work.
//! Journal hashes detect corruption, not deliberate forgery by an actor with
//! filesystem write access. Static symlinks are rejected; racing path replacement
//! by such an actor is outside the lock's guarantees. Atomic replacement preserves
//! permission bits, but does not copy ownership, ACLs, or extended attributes.

use crate::CliError;
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

pub const MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_OPERATIONS: usize = 1000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyRequest {
    pub protocol_version: String,
    pub request_id: String,
    pub method: String,
    pub params: ApplyParams,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyParams {
    pub documents: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_catalog: Option<String>,
    pub operations: Vec<AuthoringOperation>,
    /// Validate guards, operations, component schemas and assets without mutating the scene or journal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", deny_unknown_fields)]
pub enum AuthoringOperation {
    #[serde(rename = "entity.create")]
    EntityCreate {
        document_id: String,
        entity_id: String,
        entity: engine_model::EntityDef,
    },
    #[serde(rename = "entity.delete")]
    EntityDelete {
        document_id: String,
        entity_id: String,
        expected: Value,
        children: ChildrenPolicy,
    },
    #[serde(rename = "entity.rename")]
    EntityRename {
        document_id: String,
        entity_id: String,
        expected: String,
        value: String,
    },
    #[serde(rename = "entity.reparent")]
    EntityReparent {
        document_id: String,
        entity_id: String,
        expected: Value,
        value: Value,
    },
    #[serde(rename = "component.add")]
    ComponentAdd {
        document_id: String,
        entity_id: String,
        component: String,
        value: Value,
    },
    #[serde(rename = "component.remove")]
    ComponentRemove {
        document_id: String,
        entity_id: String,
        component: String,
        expected: Value,
    },
    #[serde(rename = "component.set")]
    ComponentSet {
        document_id: String,
        entity_id: String,
        component: String,
        pointer: String,
        expected: Value,
        value: Value,
    },
    #[serde(rename = "scene.replace")]
    SceneReplace { document_id: String, value: Value },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildrenPolicy {
    Reject,
    Cascade,
}

impl AuthoringOperation {
    fn document_id(&self) -> &str {
        match self {
            Self::EntityCreate { document_id, .. }
            | Self::EntityDelete { document_id, .. }
            | Self::EntityRename { document_id, .. }
            | Self::EntityReparent { document_id, .. }
            | Self::ComponentAdd { document_id, .. }
            | Self::ComponentRemove { document_id, .. }
            | Self::ComponentSet { document_id, .. }
            | Self::SceneReplace { document_id, .. } => document_id,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub protocol_version: String,
    pub request_id: String,
    pub request_digest: String,
    pub transaction_id: String,
    pub document_id: String,
    pub before_revision: String,
    pub after_revision: String,
    pub scene_revision: String,
    pub validation_catalog: String,
    pub status: String,
    pub kind: String,
    pub undo_of: Option<String>,
    pub runtime: String,
}

pub struct LoadedScene {
    pub model: Scene,
    pub value: Value,
    pub bytes: Vec<u8>,
    pub document_id: String,
    pub document_revision: String,
}

/// Model-only scene load without constructing a duplicate `serde_json::Value` DOM.
pub(crate) struct LoadedSceneModel {
    pub model: Scene,
    pub document_id: String,
    pub document_revision: String,
}

/// Model plus raw scene bytes without constructing a duplicate `serde_json::Value` DOM.
pub(crate) struct LoadedSceneBytes {
    pub model: Scene,
    pub bytes: Vec<u8>,
    pub document_id: String,
    pub document_revision: String,
}

pub struct SceneStore {
    scene_path: PathBuf,
    history: PathBuf,
    // File closure releases the OS lock on success, error, panic, or process death.
    _lock: File,
}

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Stream complete executable bytes. A worker integrity check need not retain
/// a copy of its binary while another process runs.
pub(crate) fn file_digest(path: &Path) -> Result<String, CliError> {
    Ok(bounded_file_digest(path, u64::MAX)?.0)
}

/// Return the digest and number of bytes actually read, even if the file's size
/// changes during the scan. Read at most one extra byte to detect overflow.
pub(crate) fn bounded_file_digest(path: &Path, maximum: u64) -> Result<(String, u64), CliError> {
    let file = File::open(path).map_err(|error| CliError::io(path, error))?;
    let mut input =
        std::io::BufReader::with_capacity(128 * 1024, file.take(maximum.saturating_add(1)));
    let mut hash = Sha256::new();
    let size = std::io::copy(&mut input, &mut hash).map_err(|error| CliError::io(path, error))?;
    if size > maximum {
        return Err(file_size_limit(path, maximum));
    }
    Ok((format!("{:x}", hash.finalize()), size))
}

/// Measure exact compact JSON byte length without allocating a buffer.
pub(crate) fn json_byte_len(value: &impl Serialize) -> Result<usize, CliError> {
    struct CountingWriter(usize);
    impl Write for CountingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = CountingWriter(0);
    serde_json::to_writer(&mut writer, value).map_err(crate::serialization_error)?;
    Ok(writer.0)
}

/// Stack-buffered SHA-256 writer so token-by-token `serde_json::to_writer`
/// calls feed 4 KiB blocks into `Sha256::update` instead of 1-8 byte fragments.
struct BufferedSha256 {
    hash: Sha256,
    buf: [u8; 4096],
    pos: usize,
    len: usize,
}

impl BufferedSha256 {
    fn new() -> Self {
        Self {
            hash: Sha256::new(),
            buf: [0; 4096],
            pos: 0,
            len: 0,
        }
    }

    fn finish(mut self) -> (String, usize) {
        if self.pos > 0 {
            self.hash.update(&self.buf[..self.pos]);
            self.pos = 0;
        }
        (format!("{:x}", self.hash.finalize()), self.len)
    }
}

impl Write for BufferedSha256 {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.len = self.len.saturating_add(data.len());
        if self.pos + data.len() <= self.buf.len() {
            self.buf[self.pos..self.pos + data.len()].copy_from_slice(data);
            self.pos += data.len();
            return Ok(data.len());
        }
        if self.pos > 0 {
            self.hash.update(&self.buf[..self.pos]);
            self.pos = 0;
        }
        if data.len() >= self.buf.len() {
            self.hash.update(data);
        } else {
            self.buf[..data.len()].copy_from_slice(data);
            self.pos = data.len();
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.pos > 0 {
            self.hash.update(&self.buf[..self.pos]);
            self.pos = 0;
        }
        Ok(())
    }
}

/// Stream compact JSON directly into SHA-256 without allocating an intermediate `Vec<u8>`.
pub(crate) fn json_digest(value: &impl Serialize) -> Result<String, CliError> {
    Ok(json_digest_and_len(value)?.0)
}

/// Stream compact JSON into SHA-256 while counting exact encoded bytes in one zero-alloc pass.
pub(crate) fn json_digest_and_len(value: &impl Serialize) -> Result<(String, usize), CliError> {
    let mut writer = BufferedSha256::new();
    serde_json::to_writer(&mut writer, value).map_err(crate::serialization_error)?;
    Ok(writer.finish())
}

pub fn catalog_revision() -> String {
    let compute = || match engine_runtime::application_authoring_catalog_shared() {
        Ok(catalog) => json_digest(&*catalog).expect("catalog is JSON"),
        Err(error) => json_digest(&json!({"registry_error":error})).expect("catalog is JSON"),
    };
    if !engine_runtime::has_application() {
        static BUILTIN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return BUILTIN.get_or_init(compute).clone();
    }
    compute()
}

pub fn read_bounded(path: &Path, maximum: u64) -> Result<Vec<u8>, CliError> {
    let file = File::open(path).map_err(|error| CliError::io(path, error))?;
    let capacity = file
        .metadata()
        .ok()
        .map(|meta| meta.len().min(maximum).min(16 * 1024 * 1024) as usize)
        .unwrap_or(0)
        .saturating_add(1);
    let mut bytes = Vec::with_capacity(capacity);
    file.take(maximum.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| CliError::io(path, error))?;
    if bytes.len() as u64 > maximum {
        return Err(file_size_limit(path, maximum));
    }
    Ok(bytes)
}

fn file_size_limit(path: &Path, maximum: u64) -> CliError {
    CliError::new(
        "size_limit",
        "File exceeds the allowed byte limit",
        json!({ "path": path, "maximum": maximum }),
    )
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    atomic_write_inner(path, bytes, true)
}

/// Publish a complete output only if its destination does not already exist.
/// The final hard-link operation provides the no-clobber check atomically.
pub fn atomic_write_new(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    atomic_write_inner(path, bytes, false)
}

/// Stream-copy `source` into a fresh `destination` in bounded 128 KiB chunks
/// while computing its SHA-256 digest and verifying `expected_sha256` before
/// atomic publication. Avoids buffering large executables in RAM.
pub(crate) fn atomic_copy_and_hash_new(
    source: &Path,
    destination: &Path,
    maximum: u64,
    expected_sha256: Option<&str>,
    on_mismatch: impl FnOnce() -> CliError,
) -> Result<(String, u64), CliError> {
    let mut on_mismatch = Some(on_mismatch);
    let mut outcome: Option<(String, u64)> = None;
    atomic_write_with(destination, false, |dst, temporary| {
        let mut src = File::open(source).map_err(|error| CliError::io(source, error))?;
        let mut hash = Sha256::new();
        let mut buf = vec![0_u8; 128 * 1024];
        let mut total = 0_u64;
        loop {
            let n = src
                .read(&mut buf)
                .map_err(|error| CliError::io(source, error))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > maximum {
                return Err(file_size_limit(source, maximum));
            }
            hash.update(&buf[..n]);
            dst.write_all(&buf[..n])
                .map_err(|error| CliError::io(temporary, error))?;
        }
        let actual = format!("{:x}", hash.finalize());
        if let Some(expected) = expected_sha256
            && actual != expected
        {
            return Err(on_mismatch.take().expect("mismatch callback")());
        }
        outcome = Some((actual, total));
        Ok(())
    })?;
    Ok(outcome.expect("atomic copy recorded digest"))
}

/// Stream compact JSON directly into a temporary file, aborting before
/// publication if the encoded stream exceeds `max_bytes`.
pub(crate) fn atomic_write_json_bounded(
    path: &Path,
    value: &impl Serialize,
    max_bytes: u64,
    on_limit: impl FnOnce() -> CliError,
) -> Result<(), CliError> {
    struct BoundedFileWriter<'a> {
        inner: &'a mut File,
        written: u64,
        limit: u64,
        exceeded: bool,
    }
    impl Write for BoundedFileWriter<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let next = self.written.saturating_add(buf.len() as u64);
            if next > self.limit {
                self.exceeded = true;
                return Err(std::io::Error::other(
                    "JSON payload exceeds allowed byte limit",
                ));
            }
            let n = self.inner.write(buf)?;
            self.written = self.written.saturating_add(n as u64);
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.inner.flush()
        }
    }

    let mut on_limit = Some(on_limit);
    atomic_write_with(path, true, |file, temporary| {
        let mut writer = std::io::BufWriter::with_capacity(
            64 * 1024,
            BoundedFileWriter {
                inner: file,
                written: 0,
                limit: max_bytes,
                exceeded: false,
            },
        );
        let write_result = serde_json::to_writer(&mut writer, value)
            .and_then(|()| writer.flush().map_err(serde_json::Error::io));
        match write_result {
            Ok(()) => Ok(()),
            Err(error) => {
                if writer.get_ref().exceeded {
                    Err(on_limit.take().expect("limit error callback")())
                } else if error.is_io() {
                    Err(CliError::io(
                        temporary,
                        std::io::Error::other(error.to_string()),
                    ))
                } else {
                    Err(crate::serialization_error(error))
                }
            }
        }
    })
}

fn atomic_write_inner(path: &Path, bytes: &[u8], replace: bool) -> Result<(), CliError> {
    atomic_write_with(path, replace, |file, temporary| {
        file.write_all(bytes)
            .map_err(|error| CliError::io(temporary, error))
    })
}

fn atomic_write_with(
    path: &Path,
    replace: bool,
    write_contents: impl FnOnce(&mut File, &Path) -> Result<(), CliError>,
) -> Result<(), CliError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let permissions = match fs::symlink_metadata(path) {
        Ok(_) if !replace => return Err(output_exists(path)),
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => {
            return Err(CliError::new(
                "invalid_file_type",
                "Refusing to replace a symlink or non-regular file",
                json!({ "path": path }),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(CliError::io(path, error)),
    };
    let temporary = parent.join(format!(".engine-write-{}", Uuid::new_v4()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(&temporary)
            .map_err(|error| CliError::io(&temporary, error))?;
        write_contents(&mut file, &temporary)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)
                .map_err(|error| CliError::io(&temporary, error))?;
        }
        file.sync_all()
            .map_err(|error| CliError::io(&temporary, error))?;
        // Close the temporary file handle before renaming or unlinking it so Windows
        // never sees an active handle during publication.
        drop(file);
        if replace {
            #[cfg(windows)]
            {
                let mut attempts = 0_u32;
                loop {
                    match fs::rename(&temporary, path) {
                        Ok(()) => break,
                        Err(error)
                            if attempts < 6 && matches!(error.raw_os_error(), Some(5 | 32)) =>
                        {
                            attempts += 1;
                            std::thread::sleep(std::time::Duration::from_millis(
                                5 * u64::from(attempts),
                            ));
                        }
                        Err(error) => return Err(CliError::io(path, error)),
                    }
                }
            }
            #[cfg(not(windows))]
            fs::rename(&temporary, path).map_err(|error| CliError::io(path, error))?;
        } else {
            fs::hard_link(&temporary, path).map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    output_exists(path)
                } else {
                    CliError::io(path, error)
                }
            })?;
            fs::remove_file(&temporary).map_err(|error| CliError::io(&temporary, error))?;
        }
        sync_directory(parent)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn output_exists(path: &Path) -> CliError {
    CliError::new(
        "output_exists",
        "Output path already exists; choose a new path",
        json!({ "path": path }),
    )
}

pub(crate) fn sync_directory(path: &Path) -> Result<(), CliError> {
    #[cfg(not(windows))]
    {
        File::open(path)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| CliError::io(path, error))
    }
    #[cfg(windows)]
    {
        // Windows rejects opening directories via File::open (os error 5) and has no
        // unprivileged per-directory FlushFileBuffers equivalent; NTFS journals
        // directory entry updates internally. Verify the directory exists to keep
        // error parity with Unix.
        let metadata = fs::metadata(path).map_err(|error| CliError::io(path, error))?;
        if !metadata.is_dir() {
            return Err(CliError::io(
                path,
                std::io::Error::new(std::io::ErrorKind::NotADirectory, "path is not a directory"),
            ));
        }
        Ok(())
    }
}

pub(crate) fn sync_file(path: &Path) -> Result<(), CliError> {
    #[cfg(not(windows))]
    {
        File::open(path)
            .and_then(|file| file.sync_all())
            .map_err(|error| CliError::io(path, error))
    }
    #[cfg(windows)]
    {
        // Windows FlushFileBuffers requires write access on the file handle.
        OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|file| file.sync_all())
            .map_err(|error| CliError::io(path, error))
    }
}

pub(crate) fn create_durable_directory(path: &Path) -> Result<(), CliError> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    match builder.create(path) {
        Ok(()) => sync_directory(path.parent().expect("history directory has parent")),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path).map_err(|error| CliError::io(path, error))?;
            if metadata.is_dir() {
                Ok(())
            } else {
                Err(CliError::new(
                    "invalid_history_path",
                    "History paths must be real directories, not files or symlinks",
                    json!({ "path": path }),
                ))
            }
        }
        Err(error) => Err(CliError::io(path, error)),
    }
}

fn require_history_directory(path: &Path) -> Result<(), CliError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| CliError::io(path, error))?;
    if !metadata.is_dir() {
        return Err(CliError::new(
            "invalid_history_path",
            "Journal directories cannot be symlinks or non-directories",
            json!({ "path": path }),
        ));
    }
    Ok(())
}

pub(crate) fn history_file_exists(path: &Path) -> Result<bool, CliError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(CliError::new(
            "invalid_history_path",
            "Journal files cannot be symlinks or non-regular files",
            json!({ "path": path }),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(CliError::io(path, error)),
    }
}

pub(crate) fn read_history_file(path: &Path, maximum: u64) -> Result<Vec<u8>, CliError> {
    if !history_file_exists(path)? {
        return Err(CliError::new(
            "journal_corrupt",
            "A journal file is missing",
            json!({ "path": path }),
        ));
    }
    read_bounded(path, maximum)
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), CliError> {
    atomic_write_with(path, true, |file, temporary| {
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, file);
        serde_json::to_writer_pretty(&mut writer, value)
            .and_then(|()| writer.flush().map_err(serde_json::Error::io))
            .map_err(|error| {
                if error.is_io() {
                    CliError::io(temporary, std::io::Error::other(error.to_string()))
                } else {
                    CliError::new("serialization_error", error.to_string(), Value::Null)
                }
            })
    })
}

fn parse_receipt(path: &Path) -> Result<Receipt, CliError> {
    let receipt: Receipt =
        serde_json::from_slice(&read_history_file(path, 1024 * 1024)?).map_err(|error| {
            CliError::new(
                "journal_corrupt",
                error.to_string(),
                json!({ "path": path }),
            )
        })?;
    let is_hash = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    if receipt.protocol_version != "1.0"
        || receipt.status != "committed"
        || receipt.runtime != "not_attached"
        || !is_hash(&receipt.before_revision)
        || !is_hash(&receipt.after_revision)
        || !is_hash(&receipt.request_digest)
        || !is_hash(&receipt.validation_catalog)
        || transaction_uuid(&receipt.transaction_id).ok().as_ref() != Some(&receipt.transaction_id)
        || Uuid::parse_str(&receipt.document_id).is_err()
        || check_request_id(&receipt.request_id).is_err()
        || !matches!(
            (receipt.kind.as_str(), receipt.undo_of.as_ref()),
            ("apply", None) | ("undo", Some(_))
        )
        || receipt
            .undo_of
            .as_ref()
            .is_some_and(|id| transaction_uuid(id).ok().as_ref() != Some(id))
    {
        return Err(CliError::new(
            "journal_corrupt",
            "Journal receipt has invalid identities or metadata",
            json!({ "path": path }),
        ));
    }
    Ok(receipt)
}

pub(crate) fn check_request_id(request_id: &str) -> Result<(), CliError> {
    if request_id.is_empty() || request_id.len() > 256 || request_id.chars().any(char::is_control) {
        return Err(CliError::new(
            "invalid_request_id",
            "Request ID must contain 1 to 256 bytes and no control characters",
            Value::Null,
        ));
    }
    Ok(())
}

fn transaction_uuid(transaction_id: &str) -> Result<String, CliError> {
    let id = Uuid::parse_str(transaction_id).map_err(|_| {
        CliError::new(
            "invalid_transaction_id",
            "Transaction ID must be a UUID",
            json!({ "transaction_id": transaction_id }),
        )
    })?;
    Ok(id.to_string())
}

pub(crate) fn load_scene_model(bytes: &[u8]) -> Result<LoadedSceneModel, CliError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| CliError::new("invalid_scene", error.to_string(), Value::Null))?;
    let model = engine_runtime::Simulation::parse_scene(text).map_err(|diagnostics| {
        CliError::new(
            "validation_failed",
            "Scene validation failed",
            json!({ "diagnostics": diagnostics }),
        )
    })?;
    if model.id.is_empty() {
        return Err(CliError::new(
            "invalid_scene",
            "Scene has no document ID",
            Value::Null,
        ));
    }
    let document_id = model.id.clone();
    Ok(LoadedSceneModel {
        model,
        document_id,
        document_revision: digest(bytes),
    })
}

pub(crate) fn load_scene(bytes: Vec<u8>) -> Result<LoadedScene, CliError> {
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| CliError::new("invalid_scene", error.to_string(), Value::Null))?;
    let model = engine_runtime::Simulation::parse_scene(text).map_err(|diagnostics| {
        CliError::new(
            "validation_failed",
            "Scene validation failed",
            json!({ "diagnostics": diagnostics }),
        )
    })?;
    let value: Value = serde_json::from_str(text)
        .map_err(|error| CliError::new("invalid_scene", error.to_string(), Value::Null))?;
    let document_id = value
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::new("invalid_scene", "Scene has no document ID", Value::Null))?
        .to_owned();
    Ok(LoadedScene {
        model,
        value,
        document_id,
        document_revision: digest(&bytes),
        bytes,
    })
}

fn entities_mut(scene: &mut Value) -> Result<&mut serde_json::Map<String, Value>, CliError> {
    scene
        .get_mut("entities")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            CliError::new(
                "invalid_scene",
                "Scene requires an entities object",
                json!({}),
            )
        })
}

fn entity_mut<'a>(scene: &'a mut Value, id: &str) -> Result<&'a mut Value, CliError> {
    let entities = entities_mut(scene)?;
    if entities.contains_key(id) {
        return Ok(entities.get_mut(id).expect("checked entity key"));
    }
    let matching_labels: Vec<&str> = entities
        .iter()
        .filter(|(_, entity)| {
            entity
                .get("label")
                .and_then(Value::as_str)
                .is_some_and(|label| label.eq_ignore_ascii_case(id))
        })
        .take(5)
        .map(|(uuid, _)| uuid.as_str())
        .collect();
    let mut details = json!({
        "entity_id": id,
        "entity_count": entities.len(),
    });
    if !matching_labels.is_empty() {
        details["matching_label_entity_ids"] = json!(matching_labels);
        details["hint"] = json!(
            "entity_id must be the entity UUID, not its label; use one of matching_label_entity_ids."
        );
    } else {
        details["hint"] = json!(
            "Inspect the scene with summary:true (engine_inspect) to list valid entity UUIDs."
        );
    }
    Err(CliError::new(
        "entity_not_found",
        "Entity does not exist",
        details,
    ))
}

fn components_mut<'a>(
    scene: &'a mut Value,
    id: &str,
) -> Result<&'a mut serde_json::Map<String, Value>, CliError> {
    entity_mut(scene, id)?
        .get_mut("components")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            CliError::new(
                "invalid_entity",
                "Entity requires a components object",
                json!({ "entity_id": id }),
            )
        })
}

fn expect_value(actual: &Value, expected: &Value) -> Result<(), CliError> {
    // Browser JSON transport spells 5.0 as 5. Compare exact engine numeric
    // semantics, while retaining the document revision and actual-value guard.
    if !crate::scenario::semantic_equal(actual, expected) {
        Err(CliError::new(
            "value_conflict",
            "Value differs from the request's precondition",
            json!({ "expected": expected, "actual": actual }),
        ))
    } else {
        Ok(())
    }
}

fn apply_operation(candidate: &mut Value, operation: &AuthoringOperation) -> Result<(), CliError> {
    match operation {
        AuthoringOperation::EntityCreate {
            entity_id, entity, ..
        } => {
            let entities = entities_mut(candidate)?;
            if entities.contains_key(entity_id) {
                return Err(CliError::new(
                    "entity_exists",
                    "Entity creation requires an absent ID",
                    json!({ "entity_id": entity_id }),
                ));
            }
            entities.insert(
                entity_id.clone(),
                serde_json::to_value(entity).expect("entity is JSON"),
            );
        }
        AuthoringOperation::EntityDelete {
            entity_id,
            expected,
            children,
            ..
        } => {
            expect_value(entity_mut(candidate, entity_id)?, expected)?;
            let entities = entities_mut(candidate)?;
            let mut removed = std::collections::BTreeSet::from([entity_id.clone()]);
            loop {
                let descendants: Vec<_> = entities
                    .iter()
                    .filter(|(id, entity)| {
                        !removed.contains(*id)
                            && entity
                                .get("parent")
                                .and_then(Value::as_str)
                                .is_some_and(|parent| removed.contains(parent))
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                if descendants.is_empty() {
                    break;
                }
                if matches!(children, ChildrenPolicy::Reject) {
                    return Err(CliError::new(
                        "entity_has_children",
                        "Reparent children first or choose explicit cascade deletion",
                        json!({ "entity_id": entity_id, "children": descendants }),
                    ));
                }
                removed.extend(descendants);
            }
            for id in removed {
                entities.remove(&id);
            }
        }
        AuthoringOperation::EntityRename {
            entity_id,
            expected,
            value,
            ..
        } => {
            let entity = entity_mut(candidate, entity_id)?;
            expect_value(&entity["label"], &json!(expected))?;
            entity["label"] = json!(value);
        }
        AuthoringOperation::EntityReparent {
            entity_id,
            expected,
            value,
            ..
        } => {
            let entity = entity_mut(candidate, entity_id)?;
            expect_value(&entity["parent"], expected)?;
            if !value.is_null() && !value.is_string() {
                return Err(CliError::new(
                    "invalid_parent",
                    "Parent must be an entity ID or null",
                    json!({ "entity_id": entity_id }),
                ));
            }
            entity["parent"] = value.clone();
        }
        AuthoringOperation::ComponentAdd {
            entity_id,
            component,
            value,
            ..
        } => {
            let components = components_mut(candidate, entity_id)?;
            if components.contains_key(component) {
                return Err(CliError::new(
                    "component_exists",
                    "Component addition requires an absent component",
                    json!({ "entity_id": entity_id, "component": component }),
                ));
            }
            components.insert(component.clone(), value.clone());
        }
        AuthoringOperation::ComponentRemove {
            entity_id,
            component,
            expected,
            ..
        } => {
            let components = components_mut(candidate, entity_id)?;
            let Some(actual) = components.get(component) else {
                let present: Vec<&str> = components.keys().map(String::as_str).collect();
                #[cfg(feature = "full-cli")]
                let suggestions =
                    crate::discovery::suggest_names(component, present.iter().copied(), 5);
                #[cfg(not(feature = "full-cli"))]
                let suggestions: Vec<String> = Vec::new();
                let mut details = json!({
                    "entity_id": entity_id,
                    "component": component,
                    "present_components": present,
                });
                if !suggestions.is_empty() {
                    details["suggestions"] = json!(suggestions);
                }
                return Err(CliError::new(
                    "component_not_found",
                    "Component does not exist",
                    details,
                ));
            };
            expect_value(actual, expected)?;
            components.remove(component);
        }
        AuthoringOperation::ComponentSet {
            entity_id,
            component,
            pointer,
            expected,
            value,
            ..
        } => {
            if !pointer.starts_with('/') {
                return Err(CliError::new(
                    "invalid_pointer",
                    "Pointer must address an existing component field",
                    json!({
                        "pointer": pointer,
                        "hint": "Use a leading '/' JSON pointer relative to the component value (for example '/translation/0')."
                    }),
                ));
            }
            let components = components_mut(candidate, entity_id)?;
            let Some(comp_val) = components.get_mut(component) else {
                let present: Vec<&str> = components.keys().map(String::as_str).collect();
                #[cfg(feature = "full-cli")]
                let suggestions =
                    crate::discovery::suggest_names(component, present.iter().copied(), 5);
                #[cfg(not(feature = "full-cli"))]
                let suggestions: Vec<String> = Vec::new();
                let mut details = json!({
                    "entity_id": entity_id,
                    "component": component,
                    "pointer": pointer,
                    "reason": "component_not_found",
                    "present_components": present,
                });
                if !suggestions.is_empty() {
                    details["suggestions"] = json!(suggestions);
                }
                return Err(CliError::new(
                    "field_not_found",
                    "Component or field does not exist",
                    details,
                ));
            };
            if comp_val.pointer(pointer).is_none() {
                let mut ancestor = pointer.as_str();
                let mut missing_segment = "";
                while comp_val.pointer(ancestor).is_none() {
                    if let Some((parent, seg)) = ancestor.rsplit_once('/') {
                        missing_segment = seg;
                        ancestor = parent;
                    } else {
                        ancestor = "";
                        break;
                    }
                }
                let mut details = json!({
                    "entity_id": entity_id,
                    "component": component,
                    "pointer": pointer,
                    "reason": "pointer_not_found",
                    "ancestor_pointer": ancestor,
                });
                if let Some(ancestor_val) = comp_val.pointer(ancestor) {
                    if let Some(obj) = ancestor_val.as_object() {
                        let keys: Vec<&str> = obj.keys().take(16).map(String::as_str).collect();
                        #[cfg(feature = "full-cli")]
                        let suggestions = crate::discovery::suggest_names(
                            missing_segment,
                            obj.keys().map(String::as_str),
                            5,
                        );
                        #[cfg(not(feature = "full-cli"))]
                        let suggestions: Vec<String> = {
                            let _ = missing_segment;
                            Vec::new()
                        };
                        details["available_keys"] = json!(keys);
                        if !suggestions.is_empty() {
                            details["suggestions"] = json!(suggestions);
                        }
                    } else if let Some(arr) = ancestor_val.as_array() {
                        details["array_length"] = json!(arr.len());
                    }
                }
                return Err(CliError::new(
                    "field_not_found",
                    "Component or field does not exist",
                    details,
                ));
            }
            let target = comp_val.pointer_mut(pointer).expect("checked pointer");
            expect_value(target, expected)?;
            *target = value.clone();
        }
        AuthoringOperation::SceneReplace { document_id, value } => {
            if value.get("id").and_then(Value::as_str) != Some(document_id.as_str()) {
                return Err(CliError::new(
                    "document_identity_conflict",
                    "Scene replacement must preserve the guarded document ID",
                    json!({ "document_id": document_id }),
                ));
            }
            *candidate = value.clone();
        }
    }
    Ok(())
}

pub fn authoring_schema() -> Value {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMA
        .get_or_init(|| {
            json!({
                "protocol_version": "1.0", "method": "project.apply", "transaction_scope": "one_scene",
                "required": ["protocol_version", "request_id", "method", "params"],
                "params": { "required": ["documents", "operations"], "documents": "Exactly one scene UUID mapped to its exact document_revision", "validation_catalog": "Optional authored schema and compiled authoring identity guard" },
                "operation_limit": MAX_OPERATIONS,
                "operations": [
                    {"op":"entity.create","required":["document_id","entity_id","entity"],"precondition":"Entity ID must be absent","entity":{"label":"string","parent":"entity UUID or null","components":"component type to JSON value map"}},
                    {"op":"entity.delete","required":["document_id","entity_id","expected","children"],"precondition":"expected equals the complete current entity","children":["reject","cascade"]},
                    {"op":"entity.rename","required":["document_id","entity_id","expected","value"],"precondition":"expected equals the old label","value":"string"},
                    {"op":"entity.reparent","required":["document_id","entity_id","expected","value"],"precondition":"expected equals old parent ID or null","value":"parent UUID or null; cycles rejected"},
                    {"op":"component.add","required":["document_id","entity_id","component","value"],"precondition":"Component must be absent"},
                    {"op":"component.remove","required":["document_id","entity_id","component","expected"],"precondition":"expected equals complete component value"},
                    {"op":"component.set","required":["document_id","entity_id","component","pointer","expected","value"],"precondition":"JSON pointer addresses an existing field whose value equals expected"},
                    {"op":"scene.replace","required":["document_id","value"],"precondition":"Document revision guard matches; value is a complete scene retaining the document ID"}
                ],
                "validation": "All operations apply to a candidate; complete scene validation precedes durable commit. Intermediate batch states may be invalid.",
                "retry": "Reusing a request ID with identical content returns its receipt; different content fails.",
                "undo": "Requires the scene to still have the original transaction's after_revision; restores exact before bytes as a new transaction."
            })
        })
        .clone()
}

pub fn apply_request_schema() -> Value {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMA
        .get_or_init(|| {
            let id = json!({"type":"string","format":"uuid"});
            let entity = json!({"type":"object","additionalProperties":false,"required":["label","parent","components"],"properties":{"label":{"type":"string"},"parent":{"type":["string","null"]},"components":{"type":"object"}}});
            let variants = [
                ("entity.create", vec!["entity_id", "entity"]),
                ("entity.delete", vec!["entity_id", "expected", "children"]),
                ("entity.rename", vec!["entity_id", "expected", "value"]),
                ("entity.reparent", vec!["entity_id", "expected", "value"]),
                ("component.add", vec!["entity_id", "component", "value"]),
                (
                    "component.remove",
                    vec!["entity_id", "component", "expected"],
                ),
                (
                    "component.set",
                    vec!["entity_id", "component", "pointer", "expected", "value"],
                ),
                ("scene.replace", vec!["value"]),
            ];
            let operations:Vec<_>=variants.into_iter().map(|(name,fields)|{
                let mut props=serde_json::Map::new();props.insert("op".into(),json!({"const":name}));props.insert("document_id".into(),id.clone());
                let mut required=vec!["op","document_id"];
                for field in fields{
                    required.push(field);
                    let schema=match field{"entity_id"=>id.clone(),"entity"=>entity.clone(),"component"=>json!({"type":"string"}),"pointer"=>json!({"type":"string","pattern":"^/"}),"children"=>json!({"enum":["reject","cascade"]}),
                        "expected"|"value" if name=="entity.rename"=>json!({"type":"string"}),"expected"|"value" if name=="entity.reparent"=>json!({"type":["string","null"]}),_=>json!({})};
                    props.insert(field.into(),schema);
                }
                json!({"type":"object","additionalProperties":false,"properties":props,"required":required})
            }).collect();
            json!({"type":"object","additionalProperties":false,"required":["protocol_version","request_id","method","params"],"properties":{
                "protocol_version":{"const":"1.0"},"request_id":{"type":"string","minLength":1,"maxLength":256},"method":{"const":"project.apply"},"params":{
                    "type":"object","additionalProperties":false,"required":["documents","operations"],"properties":{
                        "documents":{"type":"object","minProperties":1,"maxProperties":1,"additionalProperties":{"type":"string","pattern":"^[0-9a-f]{64}$"}},
                        "validation_catalog":{"type":"string","pattern":"^[0-9a-f]{64}$"},"operations":{"type":"array","minItems":1,"maxItems":MAX_OPERATIONS,"items":{"oneOf":operations}},
                        "dry_run":{"type":"boolean","default":false,"description":"Validate guards, operations, schemas and assets without writing the scene or transaction journal"}
                    }
                }
            }})
        })
        .clone()
}

fn contextual_request_digest(request: &ApplyRequest, context_digest: &str) -> String {
    json_digest(&json!({"request":request,"native_context":context_digest}))
        .expect("request is JSON")
}

/// The request digest pins the original supplied catalog. A receipt admitted
/// under another catalog is inconsistent journal metadata, independently of
/// whichever registry is installed when the exact request is replayed.
fn validate_contextual_catalog(request: &ApplyRequest, receipt: &Receipt) -> Result<(), CliError> {
    if request.params.validation_catalog.as_deref() != Some(receipt.validation_catalog.as_str()) {
        return Err(CliError::new(
            "journal_corrupt",
            "Native authoring receipt catalog does not match its original request",
            json!({"request_id":receipt.request_id,"transaction_id":receipt.transaction_id,
                "request_catalog":request.params.validation_catalog,"receipt_catalog":receipt.validation_catalog}),
        ));
    }
    Ok(())
}

fn source_json(bytes: &[u8]) -> Result<Value, CliError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| CliError::new("invalid_scene", error.to_string(), Value::Null))?;
    engine_model::parse_unique_json(text, engine_model::MAX_JSON_BYTES)
        .map_err(|error| CliError::new("invalid_scene", error, Value::Null))
}

fn source_scene_model(value: Value, bytes: &[u8]) -> Result<LoadedSceneModel, CliError> {
    let model: Scene = serde_json::from_value(value)
        .map_err(|error| CliError::new("invalid_scene", error.to_string(), Value::Null))?;
    Ok(LoadedSceneModel {
        document_id: model.id.clone(),
        document_revision: digest(bytes),
        model,
    })
}

#[cfg(feature = "full-cli")]
fn validate_candidate_builtins(candidate: &Value) -> Result<(), CliError> {
    let registries = crate::schema::builtin_registries()?;
    let mut diagnostics: Vec<Value> = Vec::new();
    if let Some(entities) = candidate.get("entities").and_then(Value::as_object) {
        for (entity_id, entity) in entities {
            if let Some(components) = entity.get("components").and_then(Value::as_object) {
                for (kind, payload) in components {
                    if !registries.contains(kind) {
                        continue;
                    }
                    for diag in registries.validate_component(kind, payload) {
                        diagnostics.push(json!({
                            "code": diag.code,
                            "message": diag.message,
                            "path": format!("/entities/{entity_id}/components/{kind}{}", diag.path),
                        }));
                    }
                }
            }
        }
    }
    if !diagnostics.is_empty() {
        return Err(CliError::new(
            "validation_failed",
            "Scene validation failed",
            json!({ "diagnostics": diagnostics }),
        ));
    }
    Ok(())
}

fn load_source_scene(bytes: Vec<u8>) -> Result<LoadedScene, CliError> {
    let value = source_json(&bytes)?;
    let model = Scene::deserialize(&value)
        .map_err(|error| CliError::new("invalid_scene", error.to_string(), Value::Null))?;
    Ok(LoadedScene {
        document_id: model.id.clone(),
        document_revision: digest(&bytes),
        model,
        value,
        bytes,
    })
}

impl SceneStore {
    pub fn open(scene_path: &Path) -> Result<Self, CliError> {
        Self::open_with_recovery(scene_path, true)
    }

    /// Acquire the normal cooperative lock without publishing a previous write
    /// decision. Coordination directories/locks may be created, but an observer
    /// must ask the caller to recover a pending transaction explicitly.
    pub(crate) fn open_for_observation(scene_path: &Path) -> Result<Self, CliError> {
        Self::open_with_recovery(scene_path, false)
    }

    pub(crate) fn open_for_source_builtin(scene_path: &Path) -> Result<Self, CliError> {
        let mut store = Self::open_internal(scene_path, false, true)?;
        store.recover_inner(false)?;
        Ok(store)
    }

    fn open_with_recovery(scene_path: &Path, recover: bool) -> Result<Self, CliError> {
        Self::open_internal(scene_path, recover, false)
    }

    fn open_internal(
        scene_path: &Path,
        recover: bool,
        allow_pending: bool,
    ) -> Result<Self, CliError> {
        let scene_path =
            fs::canonicalize(scene_path).map_err(|error| CliError::io(scene_path, error))?;
        if !scene_path.is_file() {
            return Err(CliError::new(
                "not_a_scene_file",
                "Scene path must identify a regular file",
                json!({ "path": scene_path }),
            ));
        }
        let path_text = scene_path.to_str().ok_or_else(|| {
            CliError::new(
                "invalid_path",
                "Scene path must be valid Unicode",
                Value::Null,
            )
        })?;
        let parent = scene_path.parent().expect("canonical file has parent");
        let engine_directory = parent.join(".engine");
        let scene_directory = engine_directory.join("scenes");
        let history = scene_directory.join(digest(path_text.as_bytes()));
        for directory in [
            &engine_directory,
            &scene_directory,
            &history,
            &history.join("requests"),
            &history.join("transactions"),
        ] {
            create_durable_directory(directory)?;
        }
        let lock_path = history.join("lock");
        history_file_exists(&lock_path)?;
        let mut lock_options = OpenOptions::new();
        lock_options
            .create(true)
            .truncate(false)
            .read(true)
            .write(true);
        #[cfg(unix)]
        lock_options.mode(0o600);
        let lock = lock_options
            .open(&lock_path)
            .map_err(|error| CliError::io(&lock_path, error))?;
        fs2::FileExt::lock_exclusive(&lock).map_err(|error| CliError::io(&lock_path, error))?;
        let mut store = Self {
            scene_path,
            history,
            _lock: lock,
        };
        if recover {
            store.recover()?;
        } else if !allow_pending && history_file_exists(&store.history.join("pending.json"))? {
            return Err(CliError::new(
                "pending_recovery",
                "Read-only observation requires the pending scene transaction to be recovered first",
                json!({"path":store.scene_path}),
            ));
        }
        Ok(store)
    }

    pub fn scene_path(&self) -> &Path {
        &self.scene_path
    }

    /// Recheck exact authored bytes without rerunning validation of an already
    /// admitted immutable scene. Opening the store still enforces path and
    /// pending-transaction rules; callers must hold the project observation guard.
    pub(crate) fn read_revision(&self) -> Result<String, CliError> {
        Ok(bounded_file_digest(&self.scene_path, MAX_DOCUMENT_BYTES)?.0)
    }

    pub fn read_scene(&self) -> Result<LoadedScene, CliError> {
        load_scene(read_bounded(&self.scene_path, MAX_DOCUMENT_BYTES)?)
    }

    pub(crate) fn read_scene_bytes(&self) -> Result<LoadedSceneBytes, CliError> {
        let bytes = read_bounded(&self.scene_path, MAX_DOCUMENT_BYTES)?;
        let loaded = load_scene_model(&bytes)?;
        Ok(LoadedSceneBytes {
            model: loaded.model,
            bytes,
            document_id: loaded.document_id,
            document_revision: loaded.document_revision,
        })
    }

    pub(crate) fn read_scene_model_len(&self) -> Result<(LoadedSceneModel, usize), CliError> {
        let bytes = read_bounded(&self.scene_path, MAX_DOCUMENT_BYTES)?;
        let len = bytes.len();
        Ok((load_scene_model(&bytes)?, len))
    }

    pub(crate) fn read_scene_model(&self) -> Result<LoadedSceneModel, CliError> {
        let bytes = read_bounded(&self.scene_path, MAX_DOCUMENT_BYTES)?;
        load_scene_model(&bytes)
    }

    pub(crate) fn read_raw_bytes_bounded(&self, maximum: u64) -> Result<Vec<u8>, CliError> {
        read_bounded(&self.scene_path, maximum)
    }

    /// Decode authored structure without a component registry. Only source
    /// inspection may use this; publication and runtime admission still require
    /// `read_scene` and the selected application's validators.
    pub(crate) fn read_source_scene(&self) -> Result<LoadedScene, CliError> {
        load_source_scene(read_bounded(
            &self.scene_path,
            engine_model::MAX_JSON_BYTES as u64,
        )?)
    }

    /// Read the same authored structure as source inspection, consuming the JSON
    /// tree when the caller only needs model metadata. No runtime registry is consulted.
    pub(crate) fn read_source_scene_model(&self) -> Result<LoadedSceneModel, CliError> {
        let bytes = read_bounded(&self.scene_path, engine_model::MAX_JSON_BYTES as u64)?;
        source_scene_model(source_json(&bytes)?, &bytes)
    }

    /// Replay only the exact contextual request. A durable matching decision is
    /// already admitted, so recovery verifies archived bytes without invoking a
    /// newer or unrelated application registry. This also works after source
    /// changes caused by publishing a scene used by `include_str!`.
    pub(crate) fn replay_contextual(
        scene_path: &Path,
        request: &ApplyRequest,
        context_digest: &str,
    ) -> Result<Option<Value>, CliError> {
        check_request_id(&request.request_id)?;
        if request.params.dry_run {
            return Ok(None);
        }
        let mut store = Self::open_internal(scene_path, false, true)?;
        let request_digest = contextual_request_digest(request, context_digest);
        let pending = store.history.join("pending.json");
        if history_file_exists(&pending)? {
            let receipt = parse_receipt(&pending)?;
            if receipt.request_id == request.request_id {
                if receipt.request_digest != request_digest {
                    return Err(CliError::new(
                        "request_id_conflict",
                        "Request ID has a durable decision with different content",
                        json!({"request_id":request.request_id,"transaction_id":receipt.transaction_id}),
                    ));
                }
                validate_contextual_catalog(request, &receipt)?;
                store.recover_inner(false)?;
            } else {
                return Err(CliError::new(
                    "pending_recovery",
                    "Another scene transaction requires recovery before authoring",
                    json!({"path":store.scene_path,"request_id":receipt.request_id,"transaction_id":receipt.transaction_id}),
                ));
            }
        }
        store
            .deduplicate(&request.request_id, &request_digest)?
            .map(|receipt| {
                validate_contextual_catalog(request, &receipt)?;
                Ok(json!(receipt))
            })
            .transpose()
    }

    fn request_path(&self, request_id: &str) -> PathBuf {
        self.history
            .join("requests")
            .join(format!("{}.json", digest(request_id.as_bytes())))
    }

    fn transaction_path(&self, transaction_id: &str) -> Result<PathBuf, CliError> {
        Ok(self
            .history
            .join("transactions")
            .join(transaction_uuid(transaction_id)?))
    }

    fn deduplicate(
        &self,
        request_id: &str,
        request_digest: &str,
    ) -> Result<Option<Receipt>, CliError> {
        let path = self.request_path(request_id);
        if !history_file_exists(&path)? {
            return Ok(None);
        }
        let receipt = parse_receipt(&path)?;
        if receipt.request_id != request_id || receipt.request_digest != request_digest {
            return Err(CliError::new(
                "request_id_conflict",
                "Request ID was already committed with different content",
                json!({ "request_id": request_id, "transaction_id": receipt.transaction_id }),
            ));
        }
        Ok(Some(receipt))
    }

    pub fn transaction(&self, request_id: &str) -> Result<Value, CliError> {
        check_request_id(request_id)?;
        let path = self.request_path(request_id);
        if !history_file_exists(&path)? {
            return Err(CliError::new(
                "transaction_not_found",
                "No committed receipt exists for this request ID",
                json!({ "request_id": request_id }),
            ));
        }
        let receipt = parse_receipt(&path)?;
        if receipt.request_id != request_id {
            return Err(CliError::new(
                "journal_corrupt",
                "Stored receipt has a mismatched request identity",
                Value::Null,
            ));
        }
        Ok(json!(receipt))
    }

    pub fn apply(&mut self, request: ApplyRequest) -> Result<Value, CliError> {
        self.apply_with_validator(request, |_| Ok(()))
    }

    pub fn apply_with_validator(
        &mut self,
        request: ApplyRequest,
        validate: impl FnOnce(&Scene) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        self.apply_inner(request, None, false, validate)
    }

    pub(crate) fn apply_with_context(
        &mut self,
        request: ApplyRequest,
        context_digest: &str,
        validate: impl FnOnce(&Scene) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        self.apply_inner(request, Some(context_digest), false, validate)
    }

    pub(crate) fn apply_source_builtin(
        &mut self,
        request: ApplyRequest,
        validate: impl FnOnce(&Scene) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        self.apply_inner(request, None, true, validate)
    }

    fn apply_inner(
        &mut self,
        request: ApplyRequest,
        context_digest: Option<&str>,
        builtin_source: bool,
        validate: impl FnOnce(&Scene) -> Result<(), CliError>,
    ) -> Result<Value, CliError> {
        check_request_id(&request.request_id)?;
        if request.protocol_version != "1.0" || request.method != "project.apply" {
            return Err(CliError::new(
                "unsupported_request",
                "Expected protocol 1.0 and method project.apply",
                Value::Null,
            ));
        }
        let dry_run = request.params.dry_run;
        let request_digest = if dry_run {
            String::new()
        } else {
            let digest_value = match context_digest {
                Some(context) => contextual_request_digest(&request, context),
                None => json_digest(&request).expect("request is JSON"),
            };
            if let Some(receipt) = self.deduplicate(&request.request_id, &digest_value)? {
                return Ok(json!(receipt));
            }
            digest_value
        };
        let loaded = if builtin_source {
            self.read_source_scene()?
        } else {
            self.read_scene()?
        };
        if request.params.documents.len() != 1
            || !request.params.documents.contains_key(&loaded.document_id)
        {
            return Err(CliError::new(
                "document_scope",
                "This CLI requires exactly one document guard for the selected scene ID",
                json!({ "document_id": loaded.document_id }),
            ));
        }
        let expected_revision = &request.params.documents[&loaded.document_id];
        if expected_revision != &loaded.document_revision {
            return Err(CliError::new(
                "revision_conflict",
                "Scene bytes changed since this request was prepared",
                json!({
                    "expected": expected_revision,
                    "actual": loaded.document_revision,
                    "hint": "Re-inspect the scene (engine_inspect) to read the current document_revision and state before retrying with a new request_id."
                }),
            ));
        }
        let catalog = catalog_revision();
        if request
            .params
            .validation_catalog
            .as_ref()
            .is_some_and(|expected| expected != &catalog)
        {
            return Err(CliError::new(
                "catalog_conflict",
                "Validation catalog does not match this engine build",
                json!({
                    "actual": catalog,
                    "hint": "Re-inspect the scene or call engine_discover to obtain the current validation_catalog."
                }),
            ));
        }
        if request.params.operations.is_empty() || request.params.operations.len() > MAX_OPERATIONS
        {
            return Err(CliError::new(
                "operation_limit",
                "A transaction requires between 1 and 1000 operations",
                json!({ "count": request.params.operations.len() }),
            ));
        }
        let LoadedScene {
            model: _,
            value: mut candidate,
            bytes: before_bytes,
            document_id,
            document_revision,
        } = loaded;
        for (index, operation) in request.params.operations.iter().enumerate() {
            if operation.document_id() != document_id {
                return Err(CliError::new(
                    "document_scope",
                    "Every operation must address the guarded scene",
                    json!({ "operation_index": index }),
                ));
            }
            apply_operation(&mut candidate, operation).map_err(|mut error| {
                if let Some(details) = error.details.as_object_mut() {
                    details.insert("operation_index".into(), json!(index));
                }
                error
            })?;
        }
        let bytes = serde_json::to_vec_pretty(&candidate).expect("candidate is JSON");
        if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
            return Err(CliError::new(
                "size_limit",
                "Candidate scene exceeds maximum document size",
                Value::Null,
            ));
        }
        let after = if builtin_source {
            validate_candidate_builtins(&candidate)?;
            source_scene_model(candidate, &bytes)?
        } else {
            load_scene_model(&bytes)?
        };
        validate(&after.model)?;
        if dry_run {
            return Ok(json!({
                "dry_run": true,
                "valid": true,
                "document_id": document_id,
                "before_revision": document_revision,
                "after_revision": after.document_revision,
                "scene_revision": after.model.revision(),
                "validation_catalog": catalog,
                "operation_count": request.params.operations.len(),
            }));
        }
        self.commit(
            before_bytes,
            document_id,
            document_revision,
            after,
            bytes,
            request.request_id,
            request_digest,
            "apply",
            None,
            !builtin_source,
        )
    }

    pub fn undo(&mut self, transaction_id: &str, request_id: String) -> Result<Value, CliError> {
        check_request_id(&request_id)?;
        let transaction_id = transaction_uuid(transaction_id)?;
        let request_digest = json_digest(&json!({ "protocol_version": "1.0", "request_id": request_id, "method": "project.undo", "transaction_id": transaction_id })).expect("undo is JSON");
        if let Some(receipt) = self.deduplicate(&request_id, &request_digest)? {
            return Ok(json!(receipt));
        }
        let folder = self.transaction_path(&transaction_id)?;
        require_history_directory(&folder)?;
        let receipt_path = folder.join("receipt.json");
        if !history_file_exists(&receipt_path)? {
            return Err(CliError::new(
                "transaction_not_found",
                "Transaction does not exist in this scene's history",
                json!({ "transaction_id": transaction_id }),
            ));
        }
        let receipt = parse_receipt(&receipt_path)?;
        if receipt.transaction_id != transaction_id {
            return Err(CliError::new(
                "journal_corrupt",
                "Transaction receipt does not match its directory identity",
                Value::Null,
            ));
        }
        let current = self.read_scene_bytes()?;
        if current.document_revision != receipt.after_revision
            || current.document_id != receipt.document_id
        {
            return Err(CliError::new(
                "undo_conflict",
                "Scene changed after this transaction; undo would overwrite subsequent edits",
                json!({ "expected": receipt.after_revision, "actual": current.document_revision }),
            ));
        }
        let before = read_history_file(&folder.join("before.json"), MAX_DOCUMENT_BYTES)?;
        if digest(&before) != receipt.before_revision {
            return Err(CliError::new(
                "journal_corrupt",
                "Undo snapshot does not match its recorded revision",
                Value::Null,
            ));
        }
        let restored = load_scene_model(&before)?;
        self.commit(
            current.bytes,
            current.document_id,
            current.document_revision,
            restored,
            before,
            request_id,
            request_digest,
            "undo",
            Some(transaction_id),
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn commit(
        &mut self,
        before_bytes: Vec<u8>,
        before_document_id: String,
        before_document_revision: String,
        after: LoadedSceneModel,
        after_bytes: Vec<u8>,
        request_id: String,
        request_digest: String,
        kind: &str,
        undo_of: Option<String>,
        validate_registry: bool,
    ) -> Result<Value, CliError> {
        let transaction_id = Uuid::new_v4().to_string();
        let folder = self.transaction_path(&transaction_id)?;
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        builder
            .create(&folder)
            .map_err(|error| CliError::io(&folder, error))?;
        // Persist snapshot bytes before the pending decision can refer to them.
        atomic_write(&folder.join("before.json"), &before_bytes)?;
        atomic_write(&folder.join("after.json"), &after_bytes)?;
        sync_directory(folder.parent().expect("transaction parent"))?;
        let receipt = Receipt {
            protocol_version: "1.0".into(),
            request_id,
            request_digest,
            transaction_id,
            document_id: before_document_id,
            before_revision: before_document_revision,
            after_revision: after.document_revision,
            scene_revision: after.model.revision(),
            validation_catalog: catalog_revision(),
            status: "committed".into(),
            kind: kind.into(),
            undo_of,
            runtime: "not_attached".into(),
        };
        // Detect a non-cooperating writer before recording the durable decision.
        let current_revision = self.read_revision()?;
        if current_revision != receipt.before_revision {
            return Err(CliError::new(
                "revision_conflict",
                "Scene changed while preparing this transaction",
                json!({ "expected": receipt.before_revision, "actual": current_revision }),
            ));
        }
        write_json(&self.history.join("pending.json"), &receipt)?;
        self.recover_inner(validate_registry)?;
        Ok(json!(receipt))
    }

    fn recover(&mut self) -> Result<(), CliError> {
        self.recover_inner(true)
    }

    fn recover_inner(&mut self, validate_registry: bool) -> Result<(), CliError> {
        let pending = self.history.join("pending.json");
        if !history_file_exists(&pending)? {
            return Ok(());
        }
        let receipt = parse_receipt(&pending)?;
        let folder = self.transaction_path(&receipt.transaction_id)?;
        require_history_directory(&folder)?;
        let before = read_history_file(&folder.join("before.json"), MAX_DOCUMENT_BYTES)?;
        let after = read_history_file(&folder.join("after.json"), MAX_DOCUMENT_BYTES)?;
        if digest(&before) != receipt.before_revision || digest(&after) != receipt.after_revision {
            return Err(CliError::new(
                "journal_corrupt",
                "Pending transaction snapshots do not match their recorded hashes",
                json!({ "transaction_id": receipt.transaction_id }),
            ));
        }
        if let Some(existing) = self.deduplicate(&receipt.request_id, &receipt.request_digest)?
            && existing.transaction_id != receipt.transaction_id
        {
            return Err(CliError::new(
                "journal_corrupt",
                "Pending request conflicts with another committed transaction",
                Value::Null,
            ));
        }
        if validate_registry && receipt.validation_catalog != catalog_revision() {
            return Err(CliError::new(
                "catalog_conflict",
                "Pending transaction requires its original validation catalog",
                json!({ "expected": receipt.validation_catalog, "actual": catalog_revision() }),
            ));
        }
        let decode = |bytes| {
            if validate_registry {
                load_scene(bytes)
            } else {
                load_source_scene(bytes)
            }
        };
        let before_scene = decode(before)?;
        let after_scene = decode(after.clone())?;
        if before_scene.document_id != receipt.document_id
            || after_scene.document_id != receipt.document_id
            || after_scene.model.revision() != receipt.scene_revision
        {
            return Err(CliError::new(
                "journal_corrupt",
                "Snapshot content does not match the receipt's scene identity",
                Value::Null,
            ));
        }
        let current = read_bounded(&self.scene_path, MAX_DOCUMENT_BYTES)?;
        let actual = digest(&current);
        if actual != receipt.before_revision && actual != receipt.after_revision {
            return Err(CliError::new(
                "reconciliation_required",
                "Scene has an external value; recovery preserved it and requires manual reconciliation with retained snapshots",
                json!({
                    "transaction_id": receipt.transaction_id, "request_id": receipt.request_id,
                    "before_revision": receipt.before_revision, "after_revision": receipt.after_revision,
                    "actual_revision": actual, "history_path": folder,
                }),
            ));
        }
        if actual == receipt.before_revision {
            atomic_write(&self.scene_path, &after)?;
        }
        if digest(&read_bounded(&self.scene_path, MAX_DOCUMENT_BYTES)?) != receipt.after_revision {
            return Err(CliError::new(
                "reconciliation_required",
                "Scene changed during journal recovery; no successful receipt was acknowledged",
                json!({ "transaction_id": receipt.transaction_id }),
            ));
        }
        write_json(&folder.join("receipt.json"), &receipt)?;
        write_json(&self.request_path(&receipt.request_id), &receipt)?;
        fs::remove_file(&pending).map_err(|error| CliError::io(&pending, error))?;
        sync_directory(&self.history)?;
        Ok(())
    }
}

#[cfg(not(feature = "full-cli"))]
fn validate_candidate_builtins(_candidate: &Value) -> Result<(), CliError> {
    Ok(())
}

#[cfg(all(test, feature = "full-cli"))]
mod numeric_guard_tests {
    use super::*;
    #[test]
    fn value_guards_accept_transport_spelling_but_reject_real_changes() {
        assert!(expect_value(&json!({"n":[5.0,-0.0]}), &json!({"n":[5,0]})).is_ok());
        assert!(expect_value(&json!(5.000001), &json!(5)).is_err());
        assert!(expect_value(&json!(9007199254740993_u64), &json!(9007199254740992_u64)).is_err());
    }
}

#[cfg(test)]
mod digest_tests {
    use super::{bounded_file_digest, digest, file_digest};

    #[test]
    fn backend_preserves_sha256_known_answers() {
        // Fixed SHA-256 answers, independent of the selected implementation.
        // Cover empty input, padding across a block and many complete blocks.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("payload");
        for (bytes, expected) in [
            (
                Vec::new(),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                b"abc".to_vec(),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".to_vec(),
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            (
                vec![b'a'; 1_000_000],
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            ),
        ] {
            assert_eq!(digest(&bytes), expected, "{} bytes", bytes.len());
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(file_digest(&path).unwrap(), expected);
            let length = bytes.len() as u64;
            assert_eq!(
                bounded_file_digest(&path, length).unwrap(),
                (expected.to_owned(), length)
            );
            if length > 0 {
                let error = bounded_file_digest(&path, length - 1).unwrap_err();
                assert_eq!(error.code, "size_limit");
                assert_eq!(error.details["maximum"], length - 1);
            }
        }
    }
}

#[cfg(test)]
mod contextual_recovery_tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, ApplyRequest) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("main.scene.json");
        let scene = json!({"schema_version":1,"id":Uuid::new_v4(),"label":"Before","entities":{}});
        fs::write(&path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        let before = SceneStore::open(&path).unwrap().read_scene().unwrap();
        let mut after = scene;
        after["label"] = json!("After");
        let request = serde_json::from_value(json!({"protocol_version":"1.0","request_id":"native-edit","method":"project.apply","params":{
            "documents":{before.document_id.clone():before.document_revision},"validation_catalog":catalog_revision(),
            "operations":[{"op":"scene.replace","document_id":before.document_id,"value":after}]}})).unwrap();
        (directory, path, request)
    }

    fn copy_request(request: &ApplyRequest) -> ApplyRequest {
        serde_json::from_value(serde_json::to_value(request).unwrap()).unwrap()
    }

    fn stage_pending(path: &Path, request: &mut ApplyRequest, published: bool) -> Receipt {
        let mut store = SceneStore::open(path).unwrap();
        let receipt: Receipt = serde_json::from_value(
            store
                .apply_with_context(copy_request(request), "context", |_| Ok(()))
                .unwrap(),
        )
        .unwrap();
        let folder = store.transaction_path(&receipt.transaction_id).unwrap();
        if !published {
            fs::write(path, fs::read(folder.join("before.json")).unwrap()).unwrap();
        }
        // Model a coherent historical admission under a different registry:
        // the original request, its digest and the receipt share that catalog.
        // Today's installed catalog deliberately differs from all three.
        let historical_catalog = digest(b"original admitting catalog");
        assert_ne!(historical_catalog, catalog_revision());
        request.params.validation_catalog = Some(historical_catalog.clone());
        let receipt = Receipt {
            validation_catalog: historical_catalog,
            request_digest: contextual_request_digest(request, "context"),
            ..receipt
        };
        write_json(&store.history.join("pending.json"), &receipt).unwrap();
        fs::remove_file(store.request_path(&receipt.request_id)).unwrap();
        fs::remove_file(folder.join("receipt.json")).unwrap();
        receipt
    }

    #[test]
    fn exact_contextual_pending_recovery_preserves_catalog_before_and_after_publication() {
        for published in [false, true] {
            let (_directory, path, mut request) = fixture();
            let pending = stage_pending(&path, &mut request, published);
            let replay = SceneStore::replay_contextual(&path, &request, "context")
                .unwrap()
                .unwrap();
            assert_eq!(replay["validation_catalog"], pending.validation_catalog);
            assert_eq!(replay["transaction_id"], pending.transaction_id);
            assert_eq!(digest(&fs::read(&path).unwrap()), pending.after_revision);
            assert_eq!(
                SceneStore::replay_contextual(&path, &request, "context").unwrap(),
                Some(replay)
            );
        }
    }

    #[test]
    fn contextual_recovery_rejects_changed_payload_context_and_unrelated_request() {
        let (_directory, path, mut request) = fixture();
        let pending = stage_pending(&path, &mut request, false);
        let original = fs::read(&path).unwrap();
        assert_eq!(
            SceneStore::replay_contextual(&path, &request, "forged")
                .unwrap_err()
                .code,
            "request_id_conflict"
        );
        let mut changed = copy_request(&request);
        changed.params.operations.clear();
        assert_eq!(
            SceneStore::replay_contextual(&path, &changed, "context")
                .unwrap_err()
                .code,
            "request_id_conflict"
        );
        let mut unrelated = copy_request(&request);
        unrelated.request_id = "another-edit".into();
        assert_eq!(
            SceneStore::replay_contextual(&path, &unrelated, "context")
                .unwrap_err()
                .code,
            "pending_recovery"
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_ne!(digest(&original), pending.after_revision);
    }

    #[test]
    fn contextual_replay_rejects_corrupt_catalog_without_publishing_or_losing_decisions() {
        for (pending, published) in [(true, false), (true, true), (false, true)] {
            let (_directory, path, mut request) = fixture();
            let mut receipt = if pending {
                stage_pending(&path, &mut request, published)
            } else {
                let mut store = SceneStore::open(&path).unwrap();
                serde_json::from_value(
                    store
                        .apply_with_context(copy_request(&request), "context", |_| Ok(()))
                        .unwrap(),
                )
                .unwrap()
            };
            let source_before_replay = fs::read(&path).unwrap();
            let record_path = {
                let store = SceneStore::open_internal(&path, false, true).unwrap();
                receipt.validation_catalog = digest(b"corrupt unrelated catalog");
                let record_path = if pending {
                    store.history.join("pending.json")
                } else {
                    store.request_path(&request.request_id)
                };
                write_json(&record_path, &receipt).unwrap();
                record_path
            };
            let record_before_replay = fs::read(&record_path).unwrap();
            assert_eq!(
                SceneStore::replay_contextual(&path, &request, "context")
                    .unwrap_err()
                    .code,
                "journal_corrupt"
            );
            assert_eq!(fs::read(&path).unwrap(), source_before_replay);
            assert_eq!(fs::read(&record_path).unwrap(), record_before_replay);
            let store = SceneStore::open_internal(&path, false, true).unwrap();
            assert_eq!(store.history.join("pending.json").is_file(), pending);
            assert_eq!(store.request_path(&request.request_id).is_file(), !pending);
        }
    }

    #[test]
    fn contextual_recovery_preserves_external_third_value_and_decision() {
        let (_directory, path, mut request) = fixture();
        stage_pending(&path, &mut request, true);
        let external = b"external third value";
        fs::write(&path, external).unwrap();
        assert_eq!(
            SceneStore::replay_contextual(&path, &request, "context")
                .unwrap_err()
                .code,
            "reconciliation_required"
        );
        assert_eq!(fs::read(&path).unwrap(), external);
        let store = SceneStore::open_internal(&path, false, true).unwrap();
        assert!(store.history.join("pending.json").is_file());
        assert!(!store.request_path(&request.request_id).is_file());
    }

    #[test]
    fn load_scene_model_and_zero_alloc_helpers_match_full_paths() {
        let (_directory, path, _request) = fixture();
        let bytes = fs::read(&path).unwrap();
        let full = load_scene(bytes.clone()).unwrap();
        let model_only = load_scene_model(&bytes).unwrap();
        assert_eq!(model_only.document_id, full.document_id);
        assert_eq!(model_only.document_revision, full.document_revision);
        assert_eq!(model_only.model.revision(), full.model.revision());

        let sample = json!({"a": 1, "b": ["hello", true, null], "c": {"nested": 42}});
        assert_eq!(
            json_byte_len(&sample).unwrap(),
            serde_json::to_vec(&sample).unwrap().len()
        );
        assert_eq!(
            json_digest(&sample).unwrap(),
            digest(&serde_json::to_vec(&sample).unwrap())
        );
        assert_eq!(catalog_revision(), catalog_revision());
    }

    #[test]
    fn atomic_write_json_bounded_streams_and_enforces_limit() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("session.json");
        let small = json!({"ok": true, "items": [1, 2, 3]});
        atomic_write_json_bounded(&target, &small, 1024, || {
            CliError::new("limit", "too big", Value::Null)
        })
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&target).unwrap()).unwrap(),
            small
        );

        let large = json!({"payload": "x".repeat(512)});
        let err = atomic_write_json_bounded(&target, &large, 64, || {
            CliError::new("debug_storage_limit", "too big", Value::Null)
        })
        .unwrap_err();
        assert_eq!(err.code, "debug_storage_limit");
        // Existing file remains intact and no temporary file lingers.
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&target).unwrap()).unwrap(),
            small
        );
        let entries: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn apply_operation_errors_include_label_component_and_pointer_hints() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hero.scene.json");
        let doc_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let entity_uuid = "11111111-1111-4111-8111-111111111111";
        let scene_json = json!({
            "schema_version": 1,
            "id": doc_id,
            "label": "Hero scene",
            "entities": {
                entity_uuid: {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                }
            }
        });
        fs::write(&path, serde_json::to_vec_pretty(&scene_json).unwrap()).unwrap();
        let mut store = SceneStore::open(&path).unwrap();
        let loaded = store.read_scene().unwrap();
        let make_request = |req_id: &str, ops: Vec<AuthoringOperation>| ApplyRequest {
            protocol_version: "1.0".into(),
            request_id: req_id.into(),
            method: "project.apply".into(),
            params: ApplyParams {
                documents: BTreeMap::from([(
                    loaded.document_id.clone(),
                    loaded.document_revision.clone(),
                )]),
                validation_catalog: None,
                operations: ops,
                dry_run: true,
            },
        };

        // Passing an entity label instead of its UUID surfaces matching_label_entity_ids.
        let err = store
            .apply(make_request(
                "label-instead-of-uuid",
                vec![AuthoringOperation::EntityRename {
                    document_id: loaded.document_id.clone(),
                    entity_id: "hero".into(),
                    expected: "Hero".into(),
                    value: "Player".into(),
                }],
            ))
            .unwrap_err();
        assert_eq!(err.code, "entity_not_found");
        assert!(
            err.details["matching_label_entity_ids"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == entity_uuid)
        );

        // ComponentSet with a typoed field pointer reports ancestor_pointer, available_keys, and suggestions.
        let err = store
            .apply(make_request(
                "typo-pointer",
                vec![AuthoringOperation::ComponentSet {
                    document_id: loaded.document_id.clone(),
                    entity_id: entity_uuid.into(),
                    component: "engine.transform3d@1".into(),
                    pointer: "/translaton".into(),
                    expected: json!([0.0, 0.0, 0.0]),
                    value: json!([1.0, 0.0, 0.0]),
                }],
            ))
            .unwrap_err();
        assert_eq!(err.code, "field_not_found");
        assert_eq!(err.details["reason"], "pointer_not_found");
        assert_eq!(err.details["ancestor_pointer"], "");
        assert!(
            err.details["suggestions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "translation")
        );

        // ComponentRemove with a typoed component name reports present_components and suggestions.
        let err = store
            .apply(make_request(
                "typo-component",
                vec![AuthoringOperation::ComponentRemove {
                    document_id: loaded.document_id.clone(),
                    entity_id: entity_uuid.into(),
                    component: "engine.transfom3d@1".into(),
                    expected: json!({}),
                }],
            ))
            .unwrap_err();
        assert_eq!(err.code, "component_not_found");
        assert!(
            err.details["suggestions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "engine.transform3d@1")
        );
    }
}
