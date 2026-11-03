//! STUB, handed to PS-3 (with a working `upsert_mark`): grants, ledger, inbox, finish queue.
//!
//! PS-2a dispatches to exactly these functions. PS-3 replaces the stub bodies and may add
//! files, but must keep every signature. Granting and idempotent stubs record a
//! `malformed` receipt and change nothing, so no grant is lost to a half-built ledger
//! (the host redelivers). Stub bodies are total and never panic.
//!
//! Function list:
//!
//! * granting: [`admit_ad_reward`], [`admit_transaction`] (consult and update
//!   `ctx.deferred` for the per-instance deferral state of the boundary)
//! * idempotent: [`purchases_finished`], [`purchases_revoked`], [`journal_floor`]
//! * [`take_inbox`] (drains the inbox in serial order; implemented)
//! * [`upsert_mark`] (implemented: the `host.session` mark upsert and LRU eviction)
use crate::state::{Ctx, InboxItem, MAX_MARKS, Mark, PlatformState};
use crate::wire::{
    AdsReward, JournalFloor, PurchasesFinished, PurchasesRevoked, PurchasesTransaction, ReceiptCode,
};
use uuid::Uuid;

/// `ads.reward(I, s)`.
pub fn admit_ad_reward(ctx: &mut Ctx, _instance: Uuid, _seq: u64, _data: AdsReward) {
    ctx.push_receipt(
        "ads.reward",
        ReceiptCode::Malformed,
        "ledger not implemented",
    );
}
/// `purchases.transaction(I, s, T)`.
pub fn admit_transaction(ctx: &mut Ctx, _instance: Uuid, _seq: u64, _data: PurchasesTransaction) {
    ctx.push_receipt(
        "purchases.transaction",
        ReceiptCode::Malformed,
        "ledger not implemented",
    );
}
/// `purchases.finished`: idempotent.
pub fn purchases_finished(ctx: &mut Ctx, _data: PurchasesFinished) {
    ctx.push_receipt(
        "purchases.finished",
        ReceiptCode::Malformed,
        "ledger not implemented",
    );
}
/// `purchases.revoked`: idempotent.
pub fn purchases_revoked(ctx: &mut Ctx, _data: PurchasesRevoked) {
    ctx.push_receipt(
        "purchases.revoked",
        ReceiptCode::Malformed,
        "ledger not implemented",
    );
}
/// `journal.floor`: idempotent.
pub fn journal_floor(ctx: &mut Ctx, _data: JournalFloor) {
    ctx.push_receipt(
        "journal.floor",
        ReceiptCode::Malformed,
        "ledger not implemented",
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
/// `instance_evicted`; the current instance holds the newest serial and is never evicted.
pub fn upsert_mark(ctx: &mut Ctx, instance: Uuid) {
    let key = instance.to_string();
    let serial = ctx.state.ledger.admission_serial;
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
            .filter(|(other, _)| **other != key)
            .min_by_key(|(other, mark)| (mark.last_serial, (*other).clone()))
            .map(|(other, _)| other.clone());
        if let Some(oldest) = oldest {
            marks.remove(&oldest);
            ctx.push_receipt("host.session", ReceiptCode::InstanceEvicted, &oldest);
        }
    }
}
