//! Immutable, checksummed experiment artifacts and exact request receipts.
//! A separate OS lock serializes experiment writers, never simulation callbacks
//! under authored-source locks. A process death leaves complete artifacts only.
use super::{MAX_ARTIFACT_BYTES, error, types::valid_id};
use crate::{
    CliError,
    store::{
        atomic_write, atomic_write_new, create_durable_directory, digest, history_file_exists,
        read_history_file, sync_file,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};

const MAX_STORE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_FILES: usize = 512;
// Creation and accounting share one inventory: no experiment type may silently
// escape the aggregate storage bound when a new artifact directory is added.
const DIRECTORIES: &[&str] = &[
    "plans",
    "evaluations",
    "receipts",
    "bundles",
    "bin",
    "jobs",
    "runs",
    "job-locks",
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReceiptPayload {
    request_digest: String,
    result: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiptEnvelope {
    payload: ReceiptPayload,
    sha256: String,
}

pub(super) struct Records {
    root: PathBuf,
    _lock: File,
}

impl Records {
    pub fn open(project: &Path) -> Result<Self, CliError> {
        Ok(Self::open_lock(project, false)?.expect("Blocking acquisition owns the record lock"))
    }

    /// Supervision must never wait behind another authoring operation's lock.
    /// Missing progress observations are preferable to disabling a worker deadline.
    pub fn try_open(project: &Path) -> Result<Option<Self>, CliError> {
        Self::open_lock(project, true)
    }

    fn open_lock(project: &Path, nonblocking: bool) -> Result<Option<Self>, CliError> {
        let engine = project.join(".engine");
        create_durable_directory(&engine)?;
        let root = engine.join("changes");
        create_durable_directory(&root)?;
        let lock = root.join("coordinator.lock");
        history_file_exists(&lock)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock)
            .map_err(|e| CliError::io(&lock, e))?;
        if nonblocking {
            match fs2::FileExt::try_lock_exclusive(&file) {
                Ok(()) => {}
                Err(cause)
                    if cause.kind() == std::io::ErrorKind::WouldBlock
                        || cause.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
                {
                    return Ok(None);
                }
                Err(cause) => return Err(CliError::io(&lock, cause)),
            }
        } else {
            fs2::FileExt::lock_exclusive(&file).map_err(|e| CliError::io(&lock, e))?;
        }
        for name in DIRECTORIES {
            create_durable_directory(&root.join(name))?;
        }
        Ok(Some(Self { root, _lock: file }))
    }

    pub fn path(&self, kind: &str, id: &str) -> PathBuf {
        self.root.join(kind).join(format!("{id}.json"))
    }

    pub fn load<T: DeserializeOwned>(&self, kind: &str, id: &str) -> Result<T, CliError> {
        valid_id(id)?;
        let path = self.path(kind, id);
        if !history_file_exists(&path)? {
            return Err(error(
                "change_not_found",
                "Immutable change artifact was not found",
            ));
        }
        let bytes = read_history_file(&path, MAX_ARTIFACT_BYTES)?;
        if digest(&bytes) != id {
            return Err(error(
                "change_corrupt",
                "Change artifact checksum differs from its identity",
            ));
        }
        serde_json::from_slice(&bytes).map_err(|e| error("change_corrupt", e.to_string()))
    }

    pub fn save(&self, kind: &str, value: &impl Serialize) -> Result<String, CliError> {
        let bytes = serde_json::to_vec(value).map_err(crate::serialization_error)?;
        if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
            return Err(error(
                "change_limit",
                "Serialized change artifact exceeds 128 MiB",
            ));
        }
        let id = digest(&bytes);
        let path = self.path(kind, &id);
        if history_file_exists(&path)? {
            if read_history_file(&path, MAX_ARTIFACT_BYTES)? != bytes {
                return Err(error(
                    "change_corrupt",
                    "Existing artifact differs from immutable bytes",
                ));
            }
        } else {
            self.reserve(bytes.len() as u64)?;
            atomic_write_new(&path, &bytes)?;
        }
        Ok(id)
    }

    pub fn receipt(
        &self,
        request_id: &str,
        request_digest: &str,
    ) -> Result<Option<Value>, CliError> {
        let path = self.path("receipts", &digest(request_id.as_bytes()));
        if !history_file_exists(&path)? {
            // Job controls commit their receipt in the same atomic document as
            // the state transition. A crash cannot separate acceptance from the
            // job it controls, or permit this request ID to be reused elsewhere.
            return super::jobs::receipt(self, request_id, request_digest);
        }
        let bytes = read_history_file(&path, 512 * 1024)?;
        let record: ReceiptEnvelope =
            serde_json::from_slice(&bytes).map_err(|e| error("change_corrupt", e.to_string()))?;
        if valid_id(&record.sha256).is_err()
            || valid_id(&record.payload.request_digest).is_err()
            || !record.payload.result.is_object()
        {
            return Err(error(
                "change_corrupt",
                "Request receipt has invalid identities or result shape",
            ));
        }
        if record.sha256 != crate::store::json_digest(&record.payload)? {
            return Err(error("change_corrupt", "Request receipt checksum differs"));
        }
        if record.payload.request_digest != request_digest {
            return Err(error(
                "request_id_conflict",
                "Change request ID already names a different payload",
            ));
        }
        Ok(Some(record.payload.result))
    }

    pub fn save_receipt(
        &self,
        request_id: &str,
        request_digest: &str,
        result: &Value,
    ) -> Result<(), CliError> {
        if self.receipt(request_id, request_digest)?.is_some() {
            return Ok(());
        }
        let bytes = receipt_bytes(request_digest, result)?;
        self.reserve(bytes.len() as u64)?;
        atomic_write_new(
            &self.path("receipts", &digest(request_id.as_bytes())),
            &bytes,
        )
    }

    /// The only mutable receipt transition: a durable evaluation admission may
    /// become one completed outcome. Call while retaining this coordinator lock.
    /// A crash before replacement leaves admission evidence and never reruns game
    /// callbacks under the same request ID.
    pub fn finish_evaluation(
        &self,
        request_id: &str,
        request_digest: &str,
        admission: &Value,
        result: &Value,
    ) -> Result<(), CliError> {
        let stored = self
            .receipt(request_id, request_digest)?
            .ok_or_else(|| error("change_corrupt", "Evaluation admission receipt is missing"))?;
        if &stored != admission || admission["interrupted"] != true || admission["passed"] != false
        {
            return Err(error(
                "change_corrupt",
                "Evaluation receipt no longer names its admitted request",
            ));
        }
        let bytes = receipt_bytes(request_digest, result)?;
        // Conservatively reserve the whole replacement, including an additional
        // file for the atomic writer. Storage failure preserves the admission.
        self.reserve(bytes.len() as u64)?;
        atomic_write(
            &self.path("receipts", &digest(request_id.as_bytes())),
            &bytes,
        )
    }

    pub fn pin_executable(&self, executable: &Path) -> Result<(PathBuf, String), CliError> {
        let (hash, size) = crate::store::bounded_file_digest(executable, 512 * 1024 * 1024)?;
        let path = self.root.join("bin").join(&hash);
        if history_file_exists(&path)? {
            if crate::store::bounded_file_digest(&path, 512 * 1024 * 1024)?.0 != hash {
                return Err(error(
                    "change_corrupt",
                    "Pinned executable checksum differs",
                ));
            }
        } else {
            let bytes = crate::store::read_bounded(executable, 512 * 1024 * 1024)?;
            if digest(&bytes) != hash {
                return Err(error("change_corrupt", "Executable changed while pinning"));
            }
            self.reserve(size)?;
            atomic_write_new(&path, &bytes)?;
        }
        // Retry also finishes permission publication if a prior process died
        // after atomically writing bytes but before making the copy executable.
        let permissions = fs::metadata(executable)
            .map_err(|e| CliError::io(executable, e))?
            .permissions();
        #[cfg(windows)]
        sync_file(&path)?;
        fs::set_permissions(&path, permissions).map_err(|e| CliError::io(&path, e))?;
        #[cfg(not(windows))]
        sync_file(&path)?;
        Ok((path, hash))
    }

    pub(super) fn reserve(&self, additional: u64) -> Result<(), CliError> {
        let mut bytes = additional;
        let mut count = 1usize;
        for name in DIRECTORIES {
            let directory = self.root.join(name);
            for entry in fs::read_dir(&directory).map_err(|e| CliError::io(&directory, e))? {
                let entry = entry.map_err(|e| CliError::io(&directory, e))?;
                if !history_file_exists(&entry.path())? {
                    continue;
                }
                bytes = bytes.saturating_add(
                    entry
                        .metadata()
                        .map_err(|e| CliError::io(&entry.path(), e))?
                        .len(),
                );
                count += 1;
                if count > MAX_FILES || bytes > MAX_STORE_BYTES {
                    return Err(error(
                        "change_storage_limit",
                        "Experiment storage permits 512 files and 1 GiB; archive old experiment artifacts explicitly",
                    ));
                }
            }
        }
        if bytes > MAX_STORE_BYTES {
            return Err(error(
                "change_storage_limit",
                "Experiment storage exceeds 1 GiB",
            ));
        }
        Ok(())
    }
}

fn receipt_bytes(request_digest: &str, result: &Value) -> Result<Vec<u8>, CliError> {
    let payload = json!({"request_digest":request_digest,"result":result});
    let sha256 = crate::store::json_digest(&payload)?;
    let bytes = serde_json::to_vec(&json!({"payload":payload,"sha256":sha256}))
        .map_err(crate::serialization_error)?;
    if bytes.len() > 512 * 1024 {
        return Err(error(
            "change_limit",
            "Change request receipt exceeds 512 KiB",
        ));
    }
    Ok(bytes)
}
