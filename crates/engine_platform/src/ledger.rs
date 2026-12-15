//! Exactly-once grants on the simulation side: the contiguous-prefix ledger for
//! `ads.reward` and `purchases.transaction`, the idempotent kinds, the held inbox and the
//! finish queue (contract: "Exactly-once grants", "Simulation ledger path").
//!
//! Admission per install instance `I` is a strict contiguous prefix. Within one boundary
//! the granting messages of `I` are considered in lane order, and the first one that
//! defers (`deferred_order` or `deferred_capacity`) puts `I` into `Ctx::deferred`, which
//! stops every later seq of `I` at that boundary. Every capacity check runs before any
//! outcome that advances `hwm[I]`, so a deferred grant is never overtaken and lost as a
//! duplicate; the host driver re-injects it at a later boundary (J2).
//!
//! An *admitted* granting message is one that advances `hwm[I]`, whatever its outcome
//! (granted, `unknown_placement`, `already_granted`, `unknown_product`, a revoked or
//! withheld record). It increments `admission_serial` first, which also orders the LRU of
//! instance marks. `duplicate`, `deferred_order` and `deferred_capacity` change nothing.
//!
//! Function list:
//!
//! * granting: [`admit_ad_reward`], [`admit_transaction`]
//! * idempotent: [`purchases_finished`], [`purchases_revoked`], [`journal_floor`]
//! * [`take_inbox`] (drains the inbox in serial order)
//! * [`upsert_mark`] (the `host.session` mark upsert and LRU eviction)
//! * [`push_inbox`] (used by the entitlement merge too)
use crate::manifest::ProductKind;
use crate::monetization::entitlements;
use crate::state::{
    Ctx, Grant, InboxEntry, InboxItem, MAX_FINISH_QUEUE, MAX_INBOX, MAX_LEDGER, MAX_MARKS, Mark,
    PlatformState, TransactionRecord,
};
use crate::wire::{
    AdsReward, JournalFloor, PlatformRequest, PurchasesFinished, PurchasesRevoked,
    PurchasesTransaction, ReceiptCode, TxState, Verification,
};
use uuid::Uuid;

const REWARD: &str = "ads.reward";
const TRANSACTION: &str = "purchases.transaction";

/// Free inbox slots.
fn inbox_free(state: &PlatformState) -> usize {
    MAX_INBOX.saturating_sub(state.inbox.items.len())
}

/// Append an inbox item with the next inbox serial. Callers check capacity first.
pub(crate) fn push_inbox(state: &mut PlatformState, item: InboxItem) {
    state.inbox.serial += 1;
    let serial = state.inbox.serial;
    state.inbox.items.push(InboxEntry { serial, item });
}

fn mark_seq(ctx: &Ctx, instance: &Uuid) -> u64 {
    ctx.state
        .ledger
        .hwm
        .get(&instance.to_string())
        .map_or(0, |mark| mark.seq)
}

fn detail(instance: &Uuid, seq: u64) -> String {
    format!("{instance} seq {seq}")
}

/// Steps 1 and 2, shared by both granting kinds. False when the message is done
/// (`duplicate` or `deferred_order`).
fn in_order(ctx: &mut Ctx, kind: &str, instance: Uuid, seq: u64) -> bool {
    let hwm = mark_seq(ctx, &instance);
    if seq <= hwm {
        ctx.push_receipt(kind, ReceiptCode::Duplicate, &detail(&instance, seq));
        return false;
    }
    if seq > hwm + 1 || ctx.deferred.contains(&instance) {
        ctx.push_receipt(kind, ReceiptCode::DeferredOrder, &detail(&instance, seq));
        ctx.deferred.insert(instance);
        return false;
    }
    true
}

/// Step 3's outcome: `hwm` stays, and nothing later of this instance is admitted at this
/// boundary.
fn defer_capacity(ctx: &mut Ctx, kind: &str, instance: Uuid, seq: u64) {
    ctx.push_receipt(kind, ReceiptCode::DeferredCapacity, &detail(&instance, seq));
    ctx.deferred.insert(instance);
}

/// The message advances `hwm[instance]` to `seq`: count it in `admission_serial`, touch
/// the instance's mark (creating it, evicting by LRU above 8) and move the mark.
/// Returns the new admission serial.
fn admit(ctx: &mut Ctx, instance: Uuid, seq: u64) -> u64 {
    ctx.state.ledger.admission_serial += 1;
    let serial = ctx.state.ledger.admission_serial;
    upsert_mark(ctx, instance);
    if let Some(mark) = ctx.state.ledger.hwm.get_mut(&instance.to_string()) {
        mark.seq = seq;
    }
    serial
}

/// What a granting message's `request` reference resolves to in the current session.
struct Reference {
    /// The reference to keep in the grant; `None` when it was absent or dropped.
    request: Option<u64>,
    /// The referenced record already reached its terminal outcome.
    late: bool,
}

/// The driver includes `request` only for a journal entry produced for a request of the
/// current session; admission drops a reference that names no record of a matching kind
/// in the current session (`request_reference_dropped`).
fn resolve_reference(
    ctx: &mut Ctx,
    kind: &str,
    request: Option<u64>,
    matches: fn(&PlatformRequest) -> bool,
) -> Reference {
    let Some(id) = request else {
        return Reference {
            request: None,
            late: false,
        };
    };
    let current = ctx.state.session.as_ref().map(|host| host.session);
    let record = ctx.state.requests.records.get(&id);
    match record {
        Some(record) if matches(&record.request) && current == Some(record.session) => Reference {
            request: Some(id),
            late: !record.pending(),
        },
        _ => {
            ctx.push_receipt(
                kind,
                ReceiptCode::RequestReferenceDropped,
                &format!("request {id}"),
            );
            Reference {
                request: None,
                late: false,
            }
        }
    }
}

/// `ads.reward(I, s)`, steps 1-5.
pub fn admit_ad_reward(ctx: &mut Ctx, instance: Uuid, seq: u64, data: AdsReward) {
    if !in_order(ctx, REWARD, instance, seq) {
        return;
    }
    if inbox_free(ctx.state) < 1 {
        defer_capacity(ctx, REWARD, instance, seq);
        return;
    }
    if !ctx
        .manifest
        .placements
        .iter()
        .any(|placement| placement.key == data.placement)
    {
        admit(ctx, instance, seq);
        ctx.push_receipt(REWARD, ReceiptCode::UnknownPlacement, &data.placement);
        return;
    }
    let reference = resolve_reference(ctx, REWARD, data.request, |request| {
        matches!(request, PlatformRequest::AdsShow { .. })
    });
    admit(ctx, instance, seq);
    if reference.late {
        ctx.push_receipt(REWARD, ReceiptCode::LateReward, &data.placement);
    }
    push_inbox(
        ctx.state,
        InboxItem::Grant(Grant::AdReward {
            placement: data.placement,
            request: reference.request,
        }),
    );
}

/// Whether the ledger can take a record for `id`: it holds it already, has a free slot,
/// or holds a `Finished` entry to evict.
fn ledger_has_room(ctx: &Ctx, id: &str) -> bool {
    let ledger = &ctx.state.ledger;
    ledger.transactions.contains_key(id)
        || ledger.transactions.len() < MAX_LEDGER
        || ledger
            .transactions
            .values()
            .any(|record| record.state == TxState::Finished)
}

/// Insert or update a record, evicting the oldest `Finished` entry when the ledger is full.
fn put_record(ctx: &mut Ctx, id: &str, record: TransactionRecord) {
    let ledger = &mut ctx.state.ledger;
    if !ledger.transactions.contains_key(id) && ledger.transactions.len() >= MAX_LEDGER {
        let oldest = ledger
            .transactions
            .iter()
            .filter(|(_, record)| record.state == TxState::Finished)
            .min_by(|a, b| (a.1.granted_serial, a.0).cmp(&(b.1.granted_serial, b.0)))
            .map(|(id, _)| id.clone());
        if let Some(oldest) = oldest {
            ledger.transactions.remove(&oldest);
        }
    }
    ledger.transactions.insert(id.to_owned(), record);
}

fn queue_finish(ctx: &mut Ctx, id: &str) {
    let queue = &mut ctx.state.ledger.finish_queue;
    if !queue.iter().any(|queued| queued == id) {
        queue.push(id.to_owned());
    }
}

/// `purchases.transaction(I, s, T)`, steps 1-8.
pub fn admit_transaction(ctx: &mut Ctx, instance: Uuid, seq: u64, data: PurchasesTransaction) {
    if !in_order(ctx, TRANSACTION, instance, seq) {
        return;
    }
    let transaction = &data.transaction;
    let id = transaction.id.as_str();

    // Step 3: the worst case of every outcome below needs two inbox slots (a grant and an
    // entitlement change), one finish-queue slot and, for an id the ledger does not hold,
    // one ledger slot (or a `Finished` entry to evict).
    if inbox_free(ctx.state) < 2
        || ctx.state.ledger.finish_queue.len() >= MAX_FINISH_QUEUE
        || !ledger_has_room(ctx, id)
    {
        defer_capacity(ctx, TRANSACTION, instance, seq);
        return;
    }

    // Step 4: an id the ledger already granted. `Withheld` and `Unknown` entries fall
    // through to be re-evaluated and updated in place.
    let existing = ctx
        .state
        .ledger
        .transactions
        .get(id)
        .map(|record| record.state);
    if matches!(
        existing,
        Some(TxState::Granted | TxState::Finished | TxState::Revoked)
    ) {
        admit(ctx, instance, seq);
        ctx.push_receipt(TRANSACTION, ReceiptCode::AlreadyGranted, id);
        if existing == Some(TxState::Granted) {
            queue_finish(ctx, id);
        }
        return;
    }

    let serial_after = ctx.state.ledger.admission_serial + 1;
    let declared = transaction.product.as_deref().and_then(|key| {
        ctx.manifest
            .products
            .iter()
            .find(|product| product.key == key)
            .map(|product| (product.key.clone(), product.kind))
    });
    let record = |product: Option<String>, kind: Option<ProductKind>, state| TransactionRecord {
        product,
        kind,
        quantity: transaction.quantity,
        granted_serial: serial_after,
        state,
    };

    // Step 5: a null or undeclared product is recorded `Unknown` and never finished, so a
    // later build that declares it can still grant it.
    let Some((product, kind)) = declared else {
        let entry = record(transaction.product.clone(), None, TxState::Unknown);
        let key = transaction.product.clone().unwrap_or_default();
        let id = id.to_owned();
        admit(ctx, instance, seq);
        put_record(ctx, &id, entry);
        ctx.push_receipt(TRANSACTION, ReceiptCode::UnknownProduct, &key);
        return;
    };

    // Step 6: first seen already revoked.
    if transaction.revoked_utc_ms.is_some() {
        let entry = record(Some(product), Some(kind), TxState::Revoked);
        let id = id.to_owned();
        admit(ctx, instance, seq);
        put_record(ctx, &id, entry);
        queue_finish(ctx, &id);
        return;
    }

    // Step 7: unverified while the manifest requires verification; never finished.
    if ctx.manifest.purchases_require_verification
        && transaction.verification == Verification::Unverified
    {
        let entry = record(Some(product), Some(kind), TxState::Withheld);
        let id = id.to_owned();
        admit(ctx, instance, seq);
        put_record(ctx, &id, entry);
        ctx.push_receipt(TRANSACTION, ReceiptCode::Unverified, &id);
        return;
    }

    // Step 8: grant.
    let reference = resolve_reference(ctx, TRANSACTION, data.request, |request| {
        matches!(
            request,
            PlatformRequest::PurchasesBuy { .. } | PlatformRequest::PurchasesRestore {}
        )
    });
    let transaction = &data.transaction;
    let id = transaction.id.clone();
    let serial = admit(ctx, instance, seq);
    put_record(
        ctx,
        &id,
        TransactionRecord {
            product: Some(product.clone()),
            kind: Some(kind),
            quantity: transaction.quantity,
            granted_serial: serial,
            state: TxState::Granted,
        },
    );
    queue_finish(ctx, &id);
    push_inbox(
        ctx.state,
        InboxItem::Grant(Grant::Purchase {
            product: product.clone(),
            product_kind: kind,
            quantity: transaction.quantity,
            transaction_id: id,
            request: reference.request,
        }),
    );
    entitlements::grant(ctx, &product, kind, transaction, serial);
}

/// `purchases.finished`: idempotent. A granted entry becomes `Finished`; a revoked one
/// stays `Revoked` (so a later `purchases.revoked` cannot claw back a grant that never
/// happened). Either way the id leaves the finish queue.
pub fn purchases_finished(ctx: &mut Ctx, data: PurchasesFinished) {
    let ledger = &mut ctx.state.ledger;
    ledger
        .finish_queue
        .retain(|queued| *queued != data.transaction_id);
    if let Some(record) = ledger.transactions.get_mut(&data.transaction_id)
        && record.state == TxState::Granted
    {
        record.state = TxState::Finished;
    }
}

/// `purchases.revoked`: idempotent. A `Granted` or `Finished` entry becomes `Revoked` and
/// the inbox receives `TransactionRevoked` with the store's type and refunded share, so a
/// game can claw back only that share. With a full inbox nothing changes (the notification
/// would be lost and the revoked state would hide it from a redelivery): the store's next
/// redelivery of the revocation applies it, and the receipt says why it waited.
pub fn purchases_revoked(ctx: &mut Ctx, data: PurchasesRevoked) {
    let Some(record) = ctx.state.ledger.transactions.get(&data.transaction_id) else {
        return;
    };
    if !matches!(record.state, TxState::Granted | TxState::Finished) {
        return;
    }
    if inbox_free(ctx.state) < 1 {
        ctx.push_receipt(
            "purchases.revoked",
            ReceiptCode::DeferredCapacity,
            &data.transaction_id,
        );
        return;
    }
    if let Some(record) = ctx.state.ledger.transactions.get_mut(&data.transaction_id) {
        record.state = TxState::Revoked;
    }
    push_inbox(
        ctx.state,
        InboxItem::TransactionRevoked {
            transaction_id: data.transaction_id,
            revocation: data.revocation,
            revoked_percent_milli: data.revoked_percent_milli,
        },
    );
}

/// `journal.floor`: raises `hwm[instance]` to `seq` when lower (receipt `floor_raised`),
/// otherwise a no-op. It is not a granting message: `admission_serial` stays.
pub fn journal_floor(ctx: &mut Ctx, data: JournalFloor) {
    if data.seq <= mark_seq(ctx, &data.instance) {
        return;
    }
    upsert_mark(ctx, data.instance);
    if let Some(mark) = ctx.state.ledger.hwm.get_mut(&data.instance.to_string()) {
        mark.seq = data.seq;
    }
    ctx.push_receipt(
        "journal.floor",
        ReceiptCode::FloorRaised,
        &detail(&data.instance, data.seq),
    );
}

/// Drain the inbox: grants and entitlement changes in serial order.
pub fn take_inbox(state: &mut PlatformState) -> Vec<InboxItem> {
    std::mem::take(&mut state.inbox.items)
        .into_iter()
        .map(|entry| entry.item)
        .collect()
}

/// Insert or touch `hwm[instance]` with `last_serial = admission_serial` (seq 0 when new).
/// Above 8 marks the least recent other instance is evicted with receipt
/// `instance_evicted`; the session's own instance and the one being touched are never
/// evicted (the contract: the current instance holds the newest serial, and a floor does
/// not advance the serial, so the session instance is excluded explicitly).
pub fn upsert_mark(ctx: &mut Ctx, instance: Uuid) {
    let key = instance.to_string();
    let serial = ctx.state.ledger.admission_serial;
    let current = ctx
        .state
        .session
        .as_ref()
        .map(|host| host.info.instance.to_string());
    let marks = &mut ctx.state.ledger.hwm;
    match marks.get_mut(&key) {
        Some(mark) => mark.last_serial = serial,
        None => {
            marks.insert(
                key.clone(),
                Mark {
                    seq: 0,
                    last_serial: serial,
                },
            );
        }
    }
    if marks.len() > MAX_MARKS {
        let oldest = marks
            .iter()
            .filter(|(other, _)| **other != key && Some(*other) != current.as_ref())
            .min_by(|(a_id, a_mark), (b_id, b_mark)| {
                (a_mark.last_serial, *a_id).cmp(&(b_mark.last_serial, *b_id))
            })
            .map(|(other, _)| other.clone());
        if let Some(oldest) = oldest {
            marks.remove(&oldest);
            ctx.push_receipt("host.session", ReceiptCode::InstanceEvicted, &oldest);
        }
    }
}
