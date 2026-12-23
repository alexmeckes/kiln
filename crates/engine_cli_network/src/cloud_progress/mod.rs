//! Durable progress synchronization. Storage never executes a game or restores a
//! checkpoint. Credentials choose the account/game scope; request bodies cannot.
use crate::{
    CliError,
    store::{atomic_write, read_bounded},
};
use engine_core::progress::ProgressSave;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};
mod server;
pub use server::{CloudServer, serve};
const MAX_STORE: usize = 20 * 1024 * 1024;
pub const MAX_REQUEST: usize = 8 * 1024 * 1024;
fn fail(code: &str, message: impl Into<String>) -> CliError {
    CliError::new(code, message, json!({}))
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    pub token_sha256: String,
    pub account: String,
    pub game_id: String,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudConfig {
    pub credentials: Vec<Credential>,
}
impl CloudConfig {
    pub fn validate(&self) -> Result<(), CliError> {
        if self.credentials.is_empty() || self.credentials.len() > 256 {
            return Err(fail("cloud_config", "Require 1..256 scoped credentials"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for c in &self.credentials {
            if !name(&c.account)
                || !name(&c.game_id)
                || c.token_sha256.len() != 64
                || !c
                    .token_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || !seen.insert(&c.token_sha256)
            {
                return Err(fail(
                    "cloud_config",
                    "Invalid or duplicate credential scope",
                ));
            }
        }
        Ok(())
    }
    fn authenticate(&self, token: &str) -> Result<&Credential, CliError> {
        if !(32..=256).contains(&token.len()) {
            return Err(fail("cloud_auth", "Invalid credential"));
        }
        let digest = hash(token.as_bytes());
        self.credentials
            .iter()
            .find(|c| {
                c.token_sha256
                    .bytes()
                    .zip(digest.bytes())
                    .fold(0, |v, (a, b)| v | (a ^ b))
                    == 0
            })
            .ok_or_else(|| fail("cloud_auth", "Invalid credential"))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CloudRequest {
    Inspect {
        slot: String,
    },
    Write {
        slot: String,
        request_id: String,
        expected_revision: Option<String>,
        save_json: String,
    },
    Remove {
        slot: String,
        request_id: String,
        expected_revision: Option<String>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CloudRecord {
    pub revision: String,
    pub content_hash: Option<String>,
    pub json: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    request_hash: String,
    result: Value,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountStore {
    serial: u64,
    slots: BTreeMap<String, CloudRecord>,
    receipts: BTreeMap<String, Receipt>,
    receipt_order: Vec<String>,
}
pub struct CloudStore {
    root: PathBuf,
    config: CloudConfig,
    _lease: File,
}
impl CloudStore {
    pub fn open(root: &Path, config: CloudConfig) -> Result<Self, CliError> {
        config.validate()?;
        fs::create_dir_all(root).map_err(|e| CliError::io(root, e))?;
        if !fs::symlink_metadata(root)
            .map_err(|e| CliError::io(root, e))?
            .is_dir()
        {
            return Err(fail("cloud_store", "Store root must be a real directory"));
        }
        let lock = root.join(".lease");
        if fs::symlink_metadata(&lock).is_ok_and(|m| !m.is_file()) {
            return Err(fail("cloud_store", "Invalid lease file"));
        }
        let lease = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock)
            .map_err(|e| CliError::io(&lock, e))?;
        lease
            .try_lock_exclusive()
            .map_err(|_| fail("cloud_busy", "Cloud store already has an owner"))?;
        Ok(Self {
            root: root.to_path_buf(),
            config,
            _lease: lease,
        })
    }
    pub fn execute(&mut self, token: &str, request: CloudRequest) -> Result<Value, CliError> {
        let credential = self.config.authenticate(token)?;
        let path = self.root.join(format!(
            "{}.json",
            hash(&serde_json::to_vec(&(&credential.account, &credential.game_id)).unwrap())
        ));
        let mut data: AccountStore = match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() => serde_json::from_slice(&read_bounded(&path, MAX_STORE as u64)?)
                .map_err(|e| fail("cloud_store", e.to_string()))?,
            Ok(_) => return Err(fail("cloud_store", "Invalid storage file")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => AccountStore::default(),
            Err(e) => return Err(CliError::io(&path, e)),
        };
        if data.slots.len() > 16
            || data.receipts.len() > 128
            || data.receipt_order.len() != data.receipts.len()
        {
            return Err(fail("cloud_store", "Invalid stored capacity"));
        }
        let (slot, mutation) = match &request {
            CloudRequest::Inspect { slot } => (slot, None),
            CloudRequest::Write {
                slot,
                request_id,
                expected_revision,
                save_json,
            } => (slot, Some((request_id, expected_revision, Some(save_json)))),
            CloudRequest::Remove {
                slot,
                request_id,
                expected_revision,
            } => (slot, Some((request_id, expected_revision, None))),
        };
        if !name(slot) {
            return Err(fail(
                "cloud_slot",
                "Slot must be 1..64 ASCII name characters",
            ));
        }
        let current = data.slots.get(slot);
        if let Some(record) = current {
            let revision = record
                .revision
                .parse::<u64>()
                .ok()
                .filter(|n| *n > 0 && *n <= data.serial && n.to_string() == record.revision);
            if revision.is_none()
                || record.content_hash != record.json.as_ref().map(|s| hash(s.as_bytes()))
            {
                return Err(fail(
                    "cloud_store",
                    "Stored revision or content hash is corrupt",
                ));
            }
            if let Some(source) = &record.json {
                let save = ProgressSave::from_json(source)
                    .map_err(|_| fail("cloud_store", "Stored progress envelope is corrupt"))?;
                if save.game_id != credential.game_id {
                    return Err(fail("cloud_store", "Stored game scope mismatch"));
                }
            }
        }
        let Some((request_id, expected, source)) = mutation else {
            return Ok(
                json!({"account":credential.account,"game_id":credential.game_id,"slot":slot,
                "revision":current.map(|v| &v.revision),"content_hash":current.and_then(|v|v.content_hash.as_ref()),"json":current.and_then(|v|v.json.as_ref())}),
            );
        };
        if uuid::Uuid::parse_str(request_id).is_err()
            || expected.as_ref().is_some_and(|v| {
                v.parse::<u64>()
                    .ok()
                    .is_none_or(|n| n == 0 || n.to_string() != *v)
            })
        {
            return Err(fail("cloud_request", "Invalid request ID or revision"));
        }
        let request_hash =
            hash(&serde_json::to_vec(&request).map_err(|e| fail("cloud_request", e.to_string()))?);
        if let Some(receipt) = data.receipts.get(request_id) {
            return if receipt.request_hash == request_hash {
                Ok(receipt.result.clone())
            } else {
                Err(fail(
                    "cloud_request_reuse",
                    "Request ID was used for different content",
                ))
            };
        }
        if current.map(|v| &v.revision) != expected.as_ref() {
            return Err(fail(
                "cloud_conflict",
                "Remote slot changed; inspect and review both versions",
            ));
        }
        if current.is_none() && data.slots.len() == 16 {
            return Err(fail(
                "cloud_capacity",
                "Account/game supports 16 slots including tombstones",
            ));
        }
        if let Some(source) = source {
            let save = ProgressSave::from_json(source)
                .map_err(|e| fail("cloud_progress", e.to_string()))?;
            if save.game_id != credential.game_id {
                return Err(fail("cloud_scope", "Progress belongs to another game"));
            }
        }
        data.serial = data
            .serial
            .checked_add(1)
            .ok_or_else(|| fail("cloud_capacity", "Revision space exhausted"))?;
        let revision = data.serial.to_string();
        let content_hash = source.map(|s| hash(s.as_bytes()));
        let result = json!({"account":credential.account,"game_id":credential.game_id,"slot":slot,"request_id":request_id,"revision":revision,"content_hash":content_hash});
        data.slots.insert(
            slot.clone(),
            CloudRecord {
                revision,
                content_hash,
                json: source.cloned(),
            },
        );
        if data.receipt_order.len() == 128 {
            let old = data.receipt_order.remove(0);
            data.receipts.remove(&old);
        }
        data.receipt_order.push(request_id.clone());
        data.receipts.insert(
            request_id.clone(),
            Receipt {
                request_hash,
                result: result.clone(),
            },
        );
        let bytes = serde_json::to_vec(&data).map_err(|e| fail("cloud_store", e.to_string()))?;
        if bytes.len() > MAX_STORE {
            return Err(fail(
                "cloud_capacity",
                "Account/game storage exceeds 20 MiB",
            ));
        }
        // State and retry receipt share one fsynced atomic replacement. An I/O
        // error after rename remains uncertain; retry the exact request ID/body.
        atomic_write(&path, &bytes)?;
        Ok(result)
    }
}
