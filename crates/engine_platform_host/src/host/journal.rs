//! The two-phase host journal, J1-J12 state.
//!
//! The journal is a versioned serde JSON file (`"format":"engine.platform.journal@1"`)
//! that the host writes beside its saves. It holds this install's `instance`, `next_seq`,
//! the entries (journaled grants and the store tokens needed to finish them), the
//! committed mark of every retained restorable progress slot and the live-ops values
//! (J12), which [`peek_live_ops`] reads before any SDK starts.
//!
//! **Two-phase writes.** [`Journal::take_write`] hands out `(version, bytes)`; the host
//! writes them atomically and confirms with [`Journal::persisted`]. An entry is
//! injectable only once a persisted version contains it: each entry remembers the version
//! of the first write that holds it (`since`; entries loaded from disk have `since == 0`).
//!
//! The in-memory bookkeeping that must not outlive the process (request ids, session ids,
//! finish timers) is `#[serde(skip)]`.
use super::{JournalWrite, LiveOps};
use crate::port::ConsentInfo;
use engine_core::progress::ProgressSave;
use engine_platform::durable::{self, DurableView};
use engine_platform::wire::{AttStatus, FinishStatus, MAX_INT, Service, Transaction, TxState};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const FORMAT: &str = "engine.platform.journal@1";
/// J6 soft bound: new `ads.show` and `purchases.buy` resolve `failed{backlog}`.
pub const SOFT_ENTRIES: usize = 512;
pub const SOFT_BYTES: usize = 512 * 1024;
/// J6 hard bound: a store callback beyond it is dropped unjournaled.
pub const HARD_ENTRIES: usize = 640;
pub const HARD_BYTES: usize = 640 * 1024;
/// J5: committed and finished transactions retained for redelivery after a rollback.
pub const MAX_RETAINED_TRANSACTIONS: usize = 256;
pub const MAX_SLOTS: u8 = 4;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Body {
    AdReward {
        placement: String,
    },
    Purchase {
        /// The store's raw transaction id (the finish token).
        store_id: String,
        /// The transaction as the simulation sees it (D10 id).
        transaction: Transaction,
        /// Play consumes consumables; iOS finishes every kind.
        consume: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// `None` for a host-only ticket: a store transaction the world already holds, kept
    /// so it can be finished once a durable save lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    pub body: Body,
    /// The mark of a durable progress save covers `seq`.
    #[serde(default)]
    pub committed: bool,
    /// A durable save listed the transaction in its finish queue (I6).
    #[serde(default)]
    pub finish_allowed: bool,
    /// The store finished it.
    #[serde(default)]
    pub finished: bool,
    #[serde(default = "ok_status")]
    pub finish_status: FinishStatus,
    /// The ledger state in the last committed view that listed the transaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<TxState>,
    /// The journal version of the first write that holds the entry.
    #[serde(skip)]
    pub since: u64,
    /// The session and request the entry was produced for (never persisted: a request id
    /// names a record of one runtime).
    #[serde(skip)]
    pub session: Option<Uuid>,
    #[serde(skip)]
    pub request: Option<u64>,
    #[serde(skip)]
    pub finish_inflight: bool,
    #[serde(skip)]
    pub finish_retry_at: Option<u64>,
}
fn ok_status() -> FinishStatus {
    FinishStatus::Ok
}

impl Entry {
    pub fn is_reward(&self) -> bool {
        matches!(self.body, Body::AdReward { .. })
    }
    pub fn store_id(&self) -> Option<&str> {
        match &self.body {
            Body::Purchase { store_id, .. } => Some(store_id),
            Body::AdReward { .. } => None,
        }
    }
    /// The simulation transaction id of a purchase.
    pub fn tx_id(&self) -> Option<&str> {
        match &self.body {
            Body::Purchase { transaction, .. } => Some(&transaction.id),
            Body::AdReward { .. } => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: String,
    instance: Uuid,
    next_seq: u64,
    entries: Vec<Entry>,
    #[serde(default)]
    slots: BTreeMap<u8, u64>,
    #[serde(default)]
    live_ops: LiveOps,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rc_fetched_utc_ms: Option<u64>,
    /// The last `consent.info` and ATT status: the previous session's status that applies
    /// when this attach's update has not finished after 10 s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    consent: Option<ConsentInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    att: Option<AttStatus>,
}

#[derive(Debug)]
pub struct Journal {
    pub instance: Uuid,
    pub next_seq: u64,
    pub entries: Vec<Entry>,
    /// Slot to the instance mark of its last durable save.
    pub slots: BTreeMap<u8, u64>,
    pub live_ops: LiveOps,
    pub rc_fetched_utc_ms: Option<u64>,
    pub consent: Option<ConsentInfo>,
    pub att: Option<AttStatus>,
    /// The version of the last write handed out.
    version: u64,
    /// The highest version the host confirmed.
    persisted: u64,
    dirty: bool,
}

/// Parse a journal image; `None` when it is not a readable journal of this format.
fn parse(bytes: &[u8]) -> Option<File> {
    let text = std::str::from_utf8(bytes).ok()?;
    let value = engine_model::parse_unique_json(text, 4 * 1024 * 1024).ok()?;
    let file: File = serde_json::from_value(value).ok()?;
    (file.format == FORMAT && file.next_seq >= 1).then_some(file)
}

/// Parse the live-ops values of a journal without building a driver (J12), for hosts that
/// start SDK modules before the driver exists. A missing or unreadable journal has none.
/// A live-ops build above 2^53 - 1 (a journal written before the remote-config bound) is
/// dropped, as it would be at fetch time: `host.update` could never travel.
pub fn peek_live_ops(journal: Option<&[u8]>) -> LiveOps {
    let mut ops = journal
        .and_then(parse)
        .map(|file| file.live_ops)
        .unwrap_or_default();
    bound_live_ops(&mut ops);
    ops
}

/// Drop every live-ops build above 2^53 - 1 (`host.update` carries it, and
/// `InputState::validate` rejects it); returns the remote-config keys dropped.
pub(crate) fn bound_live_ops(ops: &mut LiveOps) -> Vec<&'static str> {
    let mut dropped = Vec::new();
    for (key, build) in [
        ("engine_min_build", &mut ops.min_build),
        ("engine_recommended_build", &mut ops.recommended_build),
    ] {
        if build.is_some_and(|b| b > MAX_INT) {
            *build = None;
            dropped.push(key);
        }
    }
    dropped
}

impl Journal {
    pub fn fresh(instance: Uuid) -> Journal {
        Journal {
            instance,
            next_seq: 1,
            entries: Vec::new(),
            slots: BTreeMap::new(),
            live_ops: LiveOps::default(),
            rc_fetched_utc_ms: None,
            consent: None,
            att: None,
            version: 0,
            persisted: 0,
            dirty: false,
        }
    }

    /// Load a journal image. `None` for a missing or unreadable one (J1: the host then
    /// starts a new instance).
    pub fn load(bytes: &[u8]) -> Option<Journal> {
        let file = parse(bytes)?;
        let mut entries = file.entries;
        for entry in &mut entries {
            entry.since = 0;
        }
        Some(Journal {
            instance: file.instance,
            next_seq: file.next_seq,
            entries,
            slots: file.slots,
            live_ops: file.live_ops,
            rc_fetched_utc_ms: file.rc_fetched_utc_ms,
            consent: file.consent,
            att: file.att,
            version: 0,
            persisted: 0,
            dirty: false,
        })
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Hand out the next write if anything changed since the last one.
    pub fn take_write(&mut self) -> Option<JournalWrite> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        self.version += 1;
        Some(JournalWrite {
            version: self.version,
            bytes: self.to_bytes(),
        })
    }

    /// The host confirmed that `version` is durable.
    pub fn persisted(&mut self, version: u64) {
        self.persisted = self.persisted.max(version.min(self.version));
    }

    fn file_ref(&self) -> FileRef<'_> {
        FileRef {
            format: FORMAT,
            instance: self.instance,
            next_seq: self.next_seq,
            entries: &self.entries,
            slots: &self.slots,
            live_ops: &self.live_ops,
            rc_fetched_utc_ms: self.rc_fetched_utc_ms,
            consent: self.consent.as_ref(),
            att: self.att,
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&self.file_ref()).unwrap_or_default()
    }

    /// Entries and serialized bytes, for the J6 bounds.
    pub fn size(&self) -> (usize, usize) {
        struct ByteCounter(usize);
        impl std::io::Write for ByteCounter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0 += buf.len();
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut counter = ByteCounter(0);
        let bytes = if serde_json::to_writer(&mut counter, &self.file_ref()).is_ok() {
            counter.0
        } else {
            0
        };
        (self.entries.len(), bytes)
    }
    pub fn over_soft_bound(&self) -> bool {
        let (entries, bytes) = self.size();
        entries >= SOFT_ENTRIES || bytes >= SOFT_BYTES
    }
    pub fn over_hard_bound(&self) -> bool {
        let (entries, bytes) = self.size();
        entries >= HARD_ENTRIES || bytes >= HARD_BYTES
    }

    /// Whether `entry` is in a persisted write.
    pub fn is_persisted(&self, entry: &Entry) -> bool {
        entry.since <= self.persisted
    }

    fn push(&mut self, body: Body, seq: Option<u64>) -> usize {
        self.entries.push(Entry {
            seq,
            body,
            committed: false,
            finish_allowed: false,
            finished: false,
            finish_status: FinishStatus::Ok,
            ledger: None,
            since: self.version + 1,
            session: None,
            request: None,
            finish_inflight: false,
            finish_retry_at: None,
        });
        self.dirty = true;
        self.entries.len() - 1
    }

    /// J1: journal a granting event with the next seq. Returns the index of the entry.
    pub fn add_grant(&mut self, body: Body) -> usize {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.push(body, Some(seq))
    }
    /// A host-only entry with no seq.
    pub fn add_ticket(&mut self, body: Body) -> usize {
        self.push(body, None)
    }

    /// The lowest seq the journal still retains, or `next_seq` when it holds none (J9).
    pub fn lowest_seq(&self) -> u64 {
        self.entries
            .iter()
            .filter_map(|entry| entry.seq)
            .min()
            .unwrap_or(self.next_seq)
    }

    pub fn find_store(&self, store_id: &str) -> Option<usize> {
        // The newest entry: a redelivery after a floor supersedes an older one.
        self.entries
            .iter()
            .rposition(|entry| entry.store_id() == Some(store_id))
    }
    pub fn find_tx(&self, tx_id: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.tx_id() == Some(tx_id))
    }

    /// J2: persisted entries with a seq above `threshold`, in seq order.
    pub fn injectable(&self, threshold: u64) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..self.entries.len())
            .filter(|i| {
                let entry = &self.entries[*i];
                entry.seq.is_some_and(|seq| seq > threshold) && self.is_persisted(entry)
            })
            .collect();
        indices.sort_by_key(|i| self.entries[*i].seq);
        indices
    }

    /// Zero-allocation check matching `!self.injectable(threshold).is_empty()`.
    pub fn has_injectable(&self, threshold: u64) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.seq.is_some_and(|seq| seq > threshold) && self.is_persisted(entry))
    }

    /// J3 and J5: apply the view of the durable progress bytes in `slot`: the ledger state
    /// of each listed transaction, the finish queue (set only, never cleared), entries at or
    /// below this instance's mark committed, and the slot's mark (0 without one). Does not
    /// compact: the host compacts once per call. Returns whether an entry changed (the slot
    /// map is the caller's to compare).
    pub fn apply_view(&mut self, slot: u8, view: &DurableView) -> bool {
        let mut changed = false;
        for entry in &mut self.entries {
            if let Some(tx_id) = entry.tx_id() {
                let ledger = view.transactions.get(tx_id).copied().or(entry.ledger);
                let allowed =
                    entry.finish_allowed || view.finish_queue.iter().any(|id| id == tx_id);
                changed |= ledger != entry.ledger || allowed != entry.finish_allowed;
                entry.ledger = ledger;
                entry.finish_allowed = allowed;
            }
        }
        let mark = view
            .instance_marks
            .get(&self.instance)
            .copied()
            .unwrap_or(0);
        for entry in &mut self.entries {
            if !entry.committed && entry.seq.is_some_and(|seq| seq <= mark) {
                entry.committed = true;
                changed = true;
            }
        }
        self.slots.insert(slot, mark);
        changed
    }
    /// J5(d): the slot is gone. Does not compact.
    pub fn retire_slot(&mut self, slot: u8) {
        if self.slots.remove(&slot).is_some() {
            self.dirty = true;
        }
    }

    /// J5: a committed ad reward is compacted only once its seq is at or below `floor`
    /// (the host's gated, world-bounded floor; `None` compacts no reward). Committed and finished transactions are retained (at most
    /// 256, oldest finished first out); `Withheld` and `Unknown` transactions compact like
    /// rewards, because the store redelivers them.
    ///
    /// `sweep_tickets` drops finished host-only tickets. Only `committed` and `slot_retired`
    /// sweep: a launch-time compaction must not drop a finished ticket before J4's re-send
    /// has run (the world has not yet confirmed the id Finished).
    pub fn compact(&mut self, floor: Option<u64>, sweep_tickets: bool) {
        let before = self.entries.len();
        // A host-only ticket whose store transaction is finished has nothing left to do.
        if sweep_tickets {
            self.entries
                .retain(|entry| !(entry.seq.is_none() && entry.finished));
        }
        if let Some(floor) = floor {
            self.entries.retain(|entry| {
                let compactable = entry.committed
                    && entry.seq.is_some_and(|seq| seq <= floor)
                    && (entry.is_reward()
                        || matches!(entry.ledger, Some(TxState::Withheld | TxState::Unknown)));
                !compactable
            });
        }
        let purchases = self
            .entries
            .iter()
            .filter(|entry| !entry.is_reward())
            .count();
        let mut excess = purchases.saturating_sub(MAX_RETAINED_TRANSACTIONS);
        if excess > 0 {
            self.entries.retain(|entry| {
                if excess > 0 && !entry.is_reward() && entry.finished && entry.committed {
                    excess -= 1;
                    false
                } else {
                    true
                }
            });
        }
        if self.entries.len() != before {
            self.dirty = true;
        }
    }

    pub fn set_live_ops(&mut self, live_ops: LiveOps, fetched_utc_ms: Option<u64>) -> bool {
        let changed = self.live_ops != live_ops;
        if changed || fetched_utc_ms.is_some() && fetched_utc_ms != self.rc_fetched_utc_ms {
            self.live_ops = live_ops;
            self.rc_fetched_utc_ms = fetched_utc_ms.or(self.rc_fetched_utc_ms);
            self.dirty = true;
        }
        changed
    }
}

#[derive(Serialize)]
struct FileRef<'a> {
    format: &'static str,
    instance: Uuid,
    next_seq: u64,
    entries: &'a [Entry],
    slots: &'a BTreeMap<u8, u64>,
    live_ops: &'a LiveOps,
    #[serde(skip_serializing_if = "Option::is_none")]
    rc_fetched_utc_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    consent: Option<&'a ConsentInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    att: Option<AttStatus>,
}

/// The remote-config key a service's kill switch uses: `engine_service_<service>_enabled`.
pub fn service_key(service: Service) -> String {
    let name = serde_json::to_value(service)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    format!("engine_service_{name}_enabled")
}

/// The view [`engine_platform::durable::durable_view`] gives a world restored from `save`,
/// decoded from the save's own `engine.platform@1` section after
/// [`engine_platform::durable::validate`]; `None` when the save has no section this build
/// decodes and validates.
pub fn durable_view_of_progress(save: &ProgressSave) -> Option<DurableView> {
    let envelope = save.engine.get(durable::SECTION_NAME)?;
    durable::validate(envelope.version, &envelope.data).ok()?;
    let section: durable::Section = serde_json::from_value(envelope.data.clone()).ok()?;
    let ledger = section.ledger;
    Some(DurableView {
        instance_marks: ledger
            .hwm
            .iter()
            .filter_map(|(instance, mark)| Some((instance.parse().ok()?, mark.seq)))
            .collect(),
        finish_queue: ledger.finish_queue.clone(),
        transactions: ledger
            .transactions
            .iter()
            .map(|(id, record)| (id.clone(), record.state))
            .collect(),
    })
}
