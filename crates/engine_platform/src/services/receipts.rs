//! The engine-reserved `engine_platform_receipt` analytics event.
use crate::state::{Ctx, MAX_RECEIPT_EVENTS, Receipt};
use crate::wire::{Effect, ReceiptCode};

/// The exactly-once anomalies that are forwarded as analytics.
const FORWARDED: [ReceiptCode; 10] = [
    ReceiptCode::Duplicate,
    ReceiptCode::LateReward,
    ReceiptCode::Orphan,
    ReceiptCode::DeferredCapacity,
    ReceiptCode::DeferredOrder,
    ReceiptCode::Unverified,
    ReceiptCode::AlreadyGranted,
    ReceiptCode::UnknownProduct,
    ReceiptCode::FloorRaised,
    ReceiptCode::InstanceEvicted,
];

/// Called after every receipt push. For the forwarded codes it appends
/// `engine_platform_receipt{kind, code}` at most once per code and 16 times per session
/// (the set resets at `host.session`). A code counts only once its event is in the log: an
/// exhausted effect budget drops the event without a fault and the code stays unspent.
pub fn on_receipt(ctx: &mut Ctx, receipt: &Receipt) {
    let code = receipt.code;
    let emitted = &ctx.state.receipts.emitted;
    if !FORWARDED.contains(&code) || emitted.contains(&code) || emitted.len() >= MAX_RECEIPT_EVENTS
    {
        return;
    }
    let effect = Effect::PlatformReceipt {
        kind: receipt.kind.clone(),
        code,
    };
    if ctx.append_effect(effect).is_ok() {
        ctx.state.receipts.emitted.push(code);
    }
}
